mod app;
mod auth;
mod collab;
mod db;
mod domain;
#[cfg(test)]
mod tests;
mod ui;

use std::path::PathBuf;

use topcoat::asset::AssetBundle;
use tracing_subscriber::EnvFilter;

topcoat::l10n::fluent::messages!(pub(crate) "src/l10n/{locale}.ftl");

fn load_or_bundle_assets() -> AssetBundle {
    // Check if the bundle exists and is at least as fresh as the executable.
    let exe = std::env::current_exe().expect("resolve current_exe");
    let exe_dir = exe.parent().expect("exe parent dir");
    let assets_dir = exe_dir.join("assets");
    let manifest_path = assets_dir.join("manifest.toml");

    let needs_bundle = match (std::fs::metadata(&exe), std::fs::metadata(&manifest_path)) {
        (Ok(exe_meta), Ok(man_meta)) => {
            match (exe_meta.modified(), man_meta.modified()) {
                (Ok(exe_t), Ok(man_t)) => exe_t > man_t,
                _ => false,
            }
        }
        _ => true,
    };

    if needs_bundle {
        if let Ok(binary) = std::fs::read(&exe) {
            let cache_dir = exe_dir.join(".topcoat-cache");
            let config = topcoat_asset::BundlerConfig::new().cache_dir(cache_dir);
            let bundler = topcoat_asset::Bundler::new(&config);
            if let Err(err) = bundler.bundle(&binary, &assets_dir) {
                tracing::warn!("self-bundling assets failed: {err}");
            }
        }
    }

    AssetBundle::load().expect("load Topcoat asset bundle")
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let data_dir = std::env::var("PADOCS_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("./data"));

    let db = db::Db::open(&data_dir).expect("open SQLite database");
    let hub = collab::CollabHub::new();
    hub.spawn_flusher(db.clone());

    let bundle = load_or_bundle_assets();
    let router = app::router(bundle).with(db).with(hub).build();

    topcoat::start(router).await.unwrap();
}
