use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;

use clap::Parser;
use reqwest::Client;

use dataforstartups_cli::cli::{Cli, Commands, DatasetsCommand, DirectoriesCommand};
use dataforstartups_cli::client::{DfsClient, ExportResult};
use dataforstartups_cli::credentials::{default_store, resolve_access_token};
use dataforstartups_cli::error::{CliError, EXIT_OK};
use dataforstartups_cli::oauth::run_login;
use dataforstartups_cli::output::{
    write_dataset_schema, write_datasets_list, write_directory_search, write_export_link,
};

#[tokio::main]
async fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            use clap::error::ErrorKind;
            if matches!(
                err.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) {
                err.exit();
            }
            let wants_json = std::env::args_os().any(|arg| arg == "--json");
            if wants_json {
                let cli_err = CliError::InvalidFilter {
                    message: err.to_string().trim().to_string(),
                };
                let _ = writeln!(io::stderr(), "{}", cli_err.format_stderr(true));
                return ExitCode::from(cli_err.exit_code() as u8);
            }
            err.exit();
        }
    };
    let json_mode = cli.json;

    match run(cli).await {
        Ok(()) => ExitCode::from(EXIT_OK as u8),
        Err(err) => {
            let code = err.exit_code();
            let _ = writeln!(io::stderr(), "{}", err.format_stderr(json_mode));
            ExitCode::from(code as u8)
        }
    }
}

async fn run(cli: Cli) -> Result<(), CliError> {
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let store = default_store();

    match cli.command {
        Commands::Login(args) => {
            let non_interactive = cli.no_input || (!io::stdin().is_terminal() && !args.no_browser);
            let http = Client::builder()
                .user_agent(concat!("dfs/", env!("CARGO_PKG_VERSION")))
                .timeout(std::time::Duration::from_secs(cli.timeout.max(1)))
                .build()
                .map_err(|e| CliError::Network {
                    message: format!("failed to initialize HTTP client: {e}"),
                })?;

            let creds = run_login(
                &http,
                &cli.api_url,
                &args,
                non_interactive,
                store.as_ref(),
                &mut stderr,
            )
            .await?;

            if cli.json {
                serde_json::to_writer(
                    &mut stdout,
                    &serde_json::json!({
                        "authenticated": true,
                        "expires_at": creds.expires_at,
                    }),
                )?;
                writeln!(stdout)?;
            } else {
                writeln!(stdout, "Logged in to DataForStartups.")?;
            }
            Ok(())
        }
        Commands::Logout => {
            let removed = store.delete()?;
            if cli.json {
                serde_json::to_writer(
                    &mut stdout,
                    &serde_json::json!({
                        "logged_out": true,
                        "credentials_removed": removed,
                    }),
                )?;
                writeln!(stdout)?;
            } else if removed {
                writeln!(stdout, "Logged out; credentials removed.")?;
            } else {
                writeln!(stdout, "No stored credentials found.")?;
            }
            Ok(())
        }
        Commands::Datasets(datasets_args) => {
            let token = resolve_access_token(store.as_ref())?;
            let client = DfsClient::new(&cli.api_url, token, cli.timeout, cli.max_retries)?;
            match datasets_args.command {
                DatasetsCommand::List => {
                    let datasets = client.list_datasets(&mut stderr).await?;
                    write_datasets_list(&mut stdout, &datasets, cli.json)
                }
                DatasetsCommand::Describe { dataset } => {
                    let schema = client.describe_dataset(&dataset, &mut stderr).await?;
                    write_dataset_schema(&mut stdout, &schema, cli.json)
                }
                DatasetsCommand::Export(export_args) => {
                    // Release stdout lock before streaming async stdout writes.
                    drop(stdout);
                    let result = client.export_dataset(&export_args).await?;
                    let mut stdout = io::stdout().lock();
                    match result {
                        ExportResult::Link(link) => write_export_link(&mut stdout, &link, cli.json),
                        ExportResult::StreamedToStdout { bytes_written } => {
                            writeln!(stderr, "streamed {bytes_written} bytes to stdout")?;
                            Ok(())
                        }
                        ExportResult::StreamedToFile(file_result) => {
                            if cli.json {
                                serde_json::to_writer(&mut stdout, &file_result)?;
                                writeln!(stdout)?;
                            } else {
                                writeln!(
                                    stderr,
                                    "exported {} ({}) -> {} ({} bytes)",
                                    file_result.dataset,
                                    file_result.format,
                                    file_result.output,
                                    file_result.bytes_written
                                )?;
                            }
                            Ok(())
                        }
                    }
                }
            }
        }
        Commands::Directories(dir_args) => {
            let token = resolve_access_token(store.as_ref())?;
            let client = DfsClient::new(&cli.api_url, token, cli.timeout, cli.max_retries)?;
            match dir_args.command {
                DirectoriesCommand::Search(search_args) => {
                    let response = client.search_directories(&search_args, &mut stderr).await?;
                    write_directory_search(&mut stdout, &mut stderr, &response, cli.json)
                }
            }
        }
    }
}
