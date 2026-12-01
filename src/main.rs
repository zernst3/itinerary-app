// Server entry: native binary with custom Axum router + Dioxus SSR.
#[cfg(not(target_arch = "wasm32"))]
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Load local `.env` if present (no-op when env vars are supplied externally).
    let _ = dotenvy::dotenv();

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let addr: std::net::SocketAddr = match std::env::var("PORT")
        .ok()
        .and_then(|p| p.parse::<u16>().ok())
    {
        Some(port) => std::net::SocketAddr::from(([0, 0, 0, 0], port)),
        None => dioxus_cli_config::fullstack_address_or_localhost(),
    };

    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!("itinerary-app listening on http://{addr}");
    axum::serve(listener, itinerary_app::server::build_router()).await?;
    Ok(())
}

// Web entry: WASM hydration.
#[cfg(target_arch = "wasm32")]
fn main() {
    dioxus::launch(itinerary_app::App);
}
