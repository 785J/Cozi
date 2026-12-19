use std::time::Instant;

use clap::{Parser, Subcommand};
use cozi_core::{Command, EngineConfig, Event, Freshness, RequestId, TitleId};
use cozi_engine::Engine;
use cozi_storage::{StoragePaths, Store};

#[derive(Parser)]
#[command(
    name = "cozi-cli",
    about = "Cozi backend engine proof harness & diagnostics"
)]
struct Cli {
    #[arg(long)]
    simulate_offline: bool,
    #[arg(long)]
    simulate_block: Option<String>,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Print SQLite, FTS5, keyring, and host health diagnostics
    Diag,
    /// Save provider API key / token into OS Credential Manager
    SetKey {
        #[arg(long, default_value = "tmdb")]
        provider: String,
        key: String,
    },
    /// Load home shelves (cache-first + network revalidate) and measure latency
    Home,
    /// Search local FTS5 + TMDB multi
    Search { query: String },
    /// Fetch title details by internal TitleId
    Details { title_id: i64 },
    /// Clear cache.db
    CacheClear,
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "cozi=info".into()),
        )
        .init();

    let cli = Cli::parse();

    if let Commands::SetKey { provider, key } = cli.command {
        let kind = cozi_secrets::SecretKind::from_name(&provider).ok_or_else(|| {
            anyhow::anyhow!(
                "unknown provider '{provider}' (use tmdb, trakt, mdblist, tvdb, fanart, omdb)"
            )
        })?;
        cozi_secrets::set_secret(kind, &key)?;
        println!("Saved {provider} API key to the local secrets file.");
        return Ok(());
    }

    if let Commands::CacheClear = cli.command {
        let paths = StoragePaths::resolve(None, None)?;
        let store = Store::open(paths)?;
        store.clear_cache()?;
        println!("Cleared cache.db.");
        return Ok(());
    }

    let config = EngineConfig {
        simulate_offline: cli.simulate_offline,
        simulate_blocked_host: cli.simulate_block,
        ..Default::default()
    };

    let engine = Engine::spawn(config)?;
    let handle = engine.handle();
    let start = Instant::now();

    match cli.command {
        Commands::Diag => {
            handle.send(Command::Diagnostics {
                request_id: RequestId(1),
            })?;
            while let Ok(ev) = handle.event_rx.recv() {
                if let Event::Diagnostics { report, .. } = ev {
                    println!("{report:#?}");
                    break;
                }
            }
        }
        Commands::Home => {
            handle.send(Command::LoadHome {
                request_id: RequestId(1),
            })?;
            while let Ok(ev) = handle.event_rx.recv() {
                match ev {
                    Event::Home {
                        shelves, freshness, ..
                    } => {
                        println!(
                            "[{:?}ms] Home ({:?}): {} shelves",
                            start.elapsed().as_millis(),
                            freshness,
                            shelves.len()
                        );
                        for s in shelves.iter() {
                            println!("  - {} ({} items)", s.title, s.items.len());
                        }
                        if matches!(freshness, Freshness::Fresh) {
                            break;
                        }
                    }
                    Event::Error { error, .. } => {
                        eprintln!("Error: {error} -> {}", error.user_action());
                        break;
                    }
                    _ => {}
                }
            }
        }
        Commands::Search { query } => {
            handle.send(Command::Search {
                request_id: RequestId(1),
                query,
            })?;
            while let Ok(ev) = handle.event_rx.recv() {
                match ev {
                    Event::SearchResults { hits, source, .. } => {
                        println!(
                            "[{:?}ms] Search ({:?}): {} hits",
                            start.elapsed().as_millis(),
                            source,
                            hits.len()
                        );
                        for h in hits.iter().take(10) {
                            println!("  - [{}] {} ({:?})", h.id.0, h.title, h.year);
                        }
                        if matches!(source, cozi_core::LocalOrNetwork::Network) {
                            break;
                        }
                    }
                    Event::Error { error, .. } => {
                        eprintln!("Error: {error} -> {}", error.user_action());
                        break;
                    }
                    _ => {}
                }
            }
        }
        Commands::Details { title_id } => {
            handle.send(Command::LoadDetails {
                request_id: RequestId(1),
                title_id: TitleId(title_id),
                include_external_ratings: true,
            })?;
            while let Ok(ev) = handle.event_rx.recv() {
                match ev {
                    Event::Details {
                        details, freshness, ..
                    } => {
                        println!(
                            "[{:?}ms] Details ({:?}): {} ({:?}) - {} credits",
                            start.elapsed().as_millis(),
                            freshness,
                            details.summary.title,
                            details.summary.year,
                            details.credits.len()
                        );
                        if matches!(freshness, Freshness::Fresh) {
                            break;
                        }
                    }
                    Event::Error { error, .. } => {
                        eprintln!("Error: {error} -> {}", error.user_action());
                        break;
                    }
                    _ => {}
                }
            }
        }
        Commands::SetKey { .. } | Commands::CacheClear => unreachable!(),
    }

    engine.shutdown();
    Ok(())
}
