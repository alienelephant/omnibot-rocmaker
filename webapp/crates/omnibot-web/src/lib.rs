//! omnibot-web: ask for a bot (the operator allows it, or it's open) and drive it from the
//! browser (docs/ARCHITECTURE.md section 3).
//!
//! - [`registry`]: requests, leases and open bots (pure, unit-tested).
//! - [`app`]: the phones' app and the operator page.
//! - [`cmdlink`]: the Unix socket to omnibot-cmd.
//! - `fuzz` (feature `fuzz`, and in tests): the fuzz targets' logic.

pub mod app;
pub mod cmdlink;
pub mod config;
#[cfg(any(test, feature = "fuzz"))]
pub mod fuzz;
pub mod registry;

/// Runs both listeners and the link to omnibot-cmd until `shutdown`.
pub async fn run(cfg: config::Config, shutdown: impl std::future::Future<Output = ()> + Send + 'static) -> anyhow::Result<()> {
    let bots: Vec<(u8, String)> = cfg.bots.iter().map(|b| (b.id, b.name.clone())).collect();
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::channel(64);
    let app = app::App::new(app::new_registry(&bots, cfg.limits()), cmd_tx, cfg.operator_password_hash.clone());

    tokio::spawn(cmdlink::run(cfg.cmd_socket.clone(), app.clone(), cmd_rx));
    let ticker = app.clone();
    tokio::spawn(async move {
        let mut t = tokio::time::interval(std::time::Duration::from_secs(1));
        loop {
            t.tick().await;
            ticker.expire();
        }
    });

    let user = tokio::net::TcpListener::bind(cfg.listen).await?;
    let op = tokio::net::TcpListener::bind(cfg.operator_listen).await?;
    log::info!("app on http://{}, operator page on http://{}, {} bot(s)", cfg.listen, cfg.operator_listen, bots.len());
    let user_srv = axum::serve(user, app::user_router(app.clone()));
    let op_srv = axum::serve(op, app::operator_router(app.clone()));
    tokio::select! {
        r = async { user_srv.await } => r?,
        r = async { op_srv.await } => r?,
        _ = shutdown => log::info!("shutting down"),
    }
    Ok(())
}
