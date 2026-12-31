use std::io::{self, BufWriter, IsTerminal, Write};
use std::process::ExitCode;

use clap::Parser;
use reqwest::Client;

use dataforstartups_cli::cli::{Cli, Commands, DatasetsCommand, DirectoriesCommand};
use dataforstartups_cli::client::{DfsClient, ExportResult};
use dataforstartups_cli::credentials::{default_store, resolve_access_token};
use dataforstartups_cli::error::{CliError, EXIT_OK};
use dataforstartups_cli::oauth::run_login;
use dataforstartups_cli::output::{write_dataset_schema, write_datasets_list, write_export_link};
use dataforstartups_cli::query::{add_filters, run_query, QueryRequest, Record};

const STDOUT_BUF_CAPACITY: usize = 64 * 1024;

fn main() -> ExitCode {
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

    match run_sync(cli) {
        Ok(()) => ExitCode::from(EXIT_OK as u8),
        Err(err) => {
            let code = err.exit_code();
            let _ = writeln!(io::stderr(), "{}", err.format_stderr(json_mode));
            ExitCode::from(code as u8)
        }
    }
}

fn run_sync(cli: Cli) -> Result<(), CliError> {
    if matches!(cli.command, Commands::Logout) {
        let mut stdout = BufWriter::with_capacity(STDOUT_BUF_CAPACITY, io::stdout().lock());
        let store = default_store();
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
        stdout.flush()?;
        return Ok(());
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(run_async(cli))
}

async fn run_async(cli: Cli) -> Result<(), CliError> {
    let mut stdout = BufWriter::with_capacity(STDOUT_BUF_CAPACITY, io::stdout().lock());
    let mut stderr = io::stderr().lock();
    let store = default_store();

    match cli.command {
        Commands::Logout => unreachable!("handled synchronously before runtime creation"),
        Commands::Login(args) => {
            let non_interactive = cli.no_input || (!io::stdin().is_terminal() && !args.no_browser);
            let http = Client::builder()
                .user_agent(concat!("dfs/", env!("CARGO_PKG_VERSION")))
                .tcp_nodelay(true)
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
            stdout.flush()?;
            Ok(())
        }
        Commands::Datasets(datasets_args) => {
            let token = resolve_access_token(store.as_ref())?;
            let client = DfsClient::new(&cli.api_url, token, cli.timeout, cli.max_retries)?;
            match datasets_args.command {
                DatasetsCommand::List => {
                    let datasets = client.list_datasets(&mut stderr).await?;
                    write_datasets_list(&mut stdout, &datasets, cli.json)?;
                    stdout.flush()?;
                    Ok(())
                }
                DatasetsCommand::Describe { dataset } => {
                    let schema = client.describe_dataset(&dataset, &mut stderr).await?;
                    write_dataset_schema(&mut stdout, &schema, cli.json)?;
                    stdout.flush()?;
                    Ok(())
                }
                DatasetsCommand::Query(query_args) => {
                    let mut filters = Record::new();
                    add_filters(&mut filters, &query_args.filters)?;
                    let request = QueryRequest {
                        filters,
                        sort: query_args.sort.as_deref(),
                        limit: query_args.paging.limit,
                        cursor: query_args.paging.cursor,
                    };
                    run_query(
                        &client,
                        &query_args.dataset,
                        request,
                        query_args.paging.all,
                        cli.json,
                        &mut stdout,
                        &mut stderr,
                    )
                    .await
                }
                DatasetsCommand::Export(export_args) => {
                    let mut filters = export_args.filters.to_record()?;
                    add_filters(&mut filters, &export_args.raw_filters)?;
                    // Release stdout lock before streaming async stdout writes.
                    drop(stdout);
                    let result = client.export_dataset(&export_args, &filters).await?;
                    let mut stdout =
                        BufWriter::with_capacity(STDOUT_BUF_CAPACITY, io::stdout().lock());
                    match result {
                        ExportResult::Link(link) => {
                            write_export_link(&mut stdout, &link, cli.json)?;
                            stdout.flush()?;
                            Ok(())
                        }
                        ExportResult::StreamedToStdout { bytes_written } => {
                            writeln!(stderr, "streamed {bytes_written} bytes to stdout")?;
                            Ok(())
                        }
                        ExportResult::StreamedToFile(file_result) => {
                            if cli.json {
                                serde_json::to_writer(&mut stdout, &file_result)?;
                                writeln!(stdout)?;
                                stdout.flush()?;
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
                    client
                        .ensure_directory_dataset(&search_args.dataset, &mut stderr)
                        .await?;
                    let request = QueryRequest {
                        filters: search_args.filters.to_record()?,
                        sort: search_args.sort.map(|sort| sort.as_str()),
                        limit: search_args.paging.limit,
                        cursor: search_args.paging.cursor,
                    };
                    run_query(
                        &client,
                        &search_args.dataset,
                        request,
                        search_args.paging.all,
                        cli.json,
                        &mut stdout,
                        &mut stderr,
                    )
                    .await
                }
            }
        }
    }
}
