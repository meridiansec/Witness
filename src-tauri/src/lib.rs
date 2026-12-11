pub mod ai;
pub mod comparer;
pub mod database;
pub mod decoder;
pub mod demo;
pub mod environment;
pub mod error;
pub mod event_bus;
pub mod export;
pub mod history;
pub mod http;
pub mod logging;
pub mod mcp;
pub mod plugins;
pub mod project;
pub mod proxy;
pub mod repeater;
pub mod scope;
pub mod settings;
pub mod slices;
pub mod state;
pub mod tls;
pub mod tool_files;
pub mod ui_bridge;
pub mod worker;

#[cfg(test)]
mod test_support;

use state::AppState;
use std::sync::atomic::{AtomicU8, Ordering};
use tauri::{Emitter, Manager};

fn open_log_file() -> Option<(std::path::PathBuf, std::fs::File)> {
    let dir = dirs::data_local_dir()?.join("witness").join("logs");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("witness.log");
    if path.exists() {
        let _ = std::fs::rename(&path, dir.join("witness.log.1"));
    }
    let file = std::fs::File::create(&path).ok()?;
    Some((path, file))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        rustls::crypto::aws_lc_rs::default_provider()
            .install_default()
            .expect("failed to install rustls crypto provider");
    }

    let state = AppState::new();
    {
        use tracing_subscriber::prelude::*;
        let log_file = open_log_file();
        let log_path = log_file.as_ref().map(|(path, _)| path.clone());
        tracing_subscriber::registry()
            .with(
                tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
                    tracing_subscriber::EnvFilter::new(if cfg!(debug_assertions) {
                        "witness=info,witness_lib=debug"
                    } else {
                        "witness=info,witness_lib=info"
                    })
                }),
            )
            .with(tracing_subscriber::fmt::layer())
            .with(log_file.map(|(_, file)| {
                tracing_subscriber::fmt::layer()
                    .with_ansi(false)
                    .with_writer(std::sync::Mutex::new(file))
            }))
            .with(logging::LogLayer::new(state.logs.clone()))
            .try_init()
            .ok();
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let message = info
                .payload()
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
                .unwrap_or("non-string panic payload");
            let location = info
                .location()
                .map(|l| format!("{}:{}", l.file(), l.line()))
                .unwrap_or_default();
            tracing::error!(
                target: "witness_lib::panic",
                thread = std::thread::current().name().unwrap_or("<unnamed>"),
                location = %location,
                "panic: {message}"
            );
            previous(info);
        }));
        if let Some(path) = &log_path {
            tracing::info!(module = "app", path = %path.display(), "Logging to file");
        }
    }
    tracing::info!(module = "app", "Witness starting");
    let bridge_state = state.clone();

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(state)
        .on_page_load(|webview, payload| {
            // The main window starts hidden to avoid a white flash; the page shows it once
            // the splash logo is ready. This is the fallback if that script never runs.
            if payload.event() == tauri::webview::PageLoadEvent::Finished {
                let _ = webview.window().show();
            }
        })
        .setup(move |app| {
            let app_data = app
                .path()
                .app_local_data_dir()
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
            std::fs::create_dir_all(&app_data)
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
            let stronghold_salt = app_data.join("stronghold.salt");
            app.handle()
                .plugin(tauri_plugin_stronghold::Builder::with_argon2(&stronghold_salt).build())?;
            let credential_snapshot = app_data.join("ai-credentials.hold");
            bridge_state
                .ai_credentials_paths
                .lock()
                .map_err(|_| anyhow::anyhow!("AI credential path lock poisoned"))?
                .replace((credential_snapshot.clone(), stronghold_salt.clone()));
            let credentials = bridge_state.ai_credentials.clone();
            let credentials_ready = bridge_state.ai_credentials_ready.clone();
            let credentials_generation = bridge_state.ai_credentials_generation.clone();
            let initial_generation = credentials_generation.load(Ordering::Acquire);
            tauri::async_runtime::spawn(async move {
                let result = tauri::async_runtime::spawn_blocking(move || {
                    let mut expected_generation = initial_generation;
                    loop {
                        tracing::info!(module = "credentials", "initializing encrypted AI credential store");
                        let store = match crate::ai::AiCredentialStore::open(
                            &credential_snapshot,
                            &stronghold_salt,
                        ) {
                            Ok(store) => store,
                            Err(error) => {
                                let current_generation =
                                    credentials_generation.load(Ordering::Acquire);
                                if current_generation != expected_generation {
                                    expected_generation = current_generation;
                                    continue;
                                }
                                return Err(error.to_string());
                            }
                        };
                        let mut credentials = credentials
                            .lock()
                            .map_err(|_| "AI credential store lock poisoned".to_string())?;
                        let current_generation = credentials_generation.load(Ordering::Acquire);
                        if current_generation == expected_generation {
                            credentials.replace(store);
                            return Ok(());
                        }
                        drop(credentials);
                        tracing::info!(
                            module = "credentials",
                            "discarding credential store opened before a credential reset"
                        );
                        expected_generation = current_generation;
                    }
                })
                .await
                .map_err(|error| format!("AI credential store task failed: {error}"))
                .and_then(|result| result);
                match &result {
                    Ok(()) => tracing::info!(module = "credentials", "encrypted AI credential store ready"),
                    Err(error) => tracing::error!(module = "credentials", %error, "encrypted AI credential store failed to initialize"),
                }
                credentials_ready.send_replace(Some(result));
            });
            tauri::async_runtime::spawn_blocking(
                project::ProjectManager::sweep_stale_working_copies,
            );
            project::track_saved_archives(bridge_state.clone());
            ui_bridge::forward_events_to_ui(bridge_state.clone(), app.handle().clone());
            bridge_state.plugins.start(&bridge_state);
            bridge_state.mcp.attach(app.handle().clone());
            let mcp_state = bridge_state.clone();
            tauri::async_runtime::spawn(async move {
                let settings = mcp_state.settings.read().await.clone();
                if settings.mcp_enabled {
                    if let Err(error) = mcp_state.mcp.apply(&settings).await {
                        tracing::warn!(module = "mcp", %error, "Witness MCP server did not start");
                    }
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            ui_bridge::get_app_snapshot,
            ui_bridge::update_settings,
            ui_bridge::take_settings_notice,
            ui_bridge::set_proxy_environment,
            ui_bridge::ai_infer,
            ui_bridge::cancel_ai_infer,
            ui_bridge::test_ai_connection,
            ui_bridge::set_ai_api_key,
            ui_bridge::delete_ai_api_key,
            ui_bridge::get_ai_api_key_status,
            ui_bridge::get_ai_runtime_status,
            ui_bridge::generate_ca_certificate,
            ui_bridge::start_proxy,
            ui_bridge::stop_proxy,
            ui_bridge::get_recent_projects,
            ui_bridge::create_project,
            ui_bridge::create_temporary_project,
            ui_bridge::create_demo_project,
            ui_bridge::save_temporary_project,
            ui_bridge::open_project,
            ui_bridge::pick_project_file,
            ui_bridge::pick_project_save_path,
            ui_bridge::close_project,
            ui_bridge::delete_project,
            ui_bridge::list_recoverable_projects,
            ui_bridge::recover_project,
            ui_bridge::discard_recoverable_project,
            ui_bridge::prepare_update_restart,
            ui_bridge::cancel_update_restart,
            ui_bridge::take_update_resume,
            ui_bridge::query_history,
            ui_bridge::query_history_page,
            ui_bridge::summarize_history,
            ui_bridge::list_history_endpoints,
            ui_bridge::history_neighbors,
            ui_bridge::get_history_detail,
            ui_bridge::delete_history_entry,
            ui_bridge::delete_history_entries,
            ui_bridge::tool_export_history,
            ui_bridge::clear_history,
            ui_bridge::list_slices,
            ui_bridge::create_slice,
            ui_bridge::set_slice_paused,
            ui_bridge::rename_slice,
            ui_bridge::duplicate_slice,
            ui_bridge::delete_slice,
            ui_bridge::list_forge_chats,
            ui_bridge::load_forge_chat,
            ui_bridge::save_forge_chat,
            ui_bridge::delete_forge_chat,
            ui_bridge::import_forge_chats,
            ui_bridge::list_artifacts,
            ui_bridge::read_artifact,
            ui_bridge::create_artifact,
            ui_bridge::replace_artifact_body,
            ui_bridge::patch_artifact_body,
            ui_bridge::rename_artifact,
            ui_bridge::move_artifact,
            ui_bridge::set_artifact_tags,
            ui_bridge::duplicate_artifact,
            ui_bridge::delete_artifact,
            ui_bridge::create_artifact_folder,
            ui_bridge::rename_artifact_folder,
            ui_bridge::move_artifact_folder,
            ui_bridge::delete_artifact_folder,
            ui_bridge::release_artifact_locks,
            ui_bridge::create_fuzz_scan,
            ui_bridge::complete_fuzz_scan,
            ui_bridge::append_fuzz_results,
            ui_bridge::list_fuzz_results,
            ui_bridge::count_fuzz_results,
            ui_bridge::get_fuzz_result_bodies,
            ui_bridge::delete_fuzz_results,
            ui_bridge::delete_fuzz_scans,
            ui_bridge::retain_fuzz_scans,
            ui_bridge::get_organizer,
            ui_bridge::get_organizer_summary,
            ui_bridge::get_organizer_item,
            ui_bridge::search_organizer_bodies,
            ui_bridge::create_organizer_folder,
            ui_bridge::update_organizer_folder,
            ui_bridge::delete_organizer_folder,
            ui_bridge::create_organizer_item,
            ui_bridge::update_organizer_item,
            ui_bridge::patch_organizer_items,
            ui_bridge::organizer_history_links,
            ui_bridge::delete_organizer_item,
            ui_bridge::replay_history_put,
            ui_bridge::replay_history_import,
            ui_bridge::replay_history_read,
            ui_bridge::replay_history_list,
            ui_bridge::replay_history_counts,
            ui_bridge::replay_history_delete,
            ui_bridge::replay_history_copy,
            ui_bridge::replay_history_prune,
            ui_bridge::replay_history_search,
            ui_bridge::replay_tab_content_put,
            ui_bridge::replay_tab_content_import,
            ui_bridge::replay_tab_content_read,
            ui_bridge::replay_tab_content_delete,
            ui_bridge::replay_tab_content_copy,
            ui_bridge::replay_tab_content_prune,
            ui_bridge::replay_tab_content_search,
            ui_bridge::import_organizer,
            ui_bridge::export_organizer_json,
            ui_bridge::import_organizer_json,
            ui_bridge::fetch_spec_document,
            ui_bridge::fetch_announcements,
            ui_bridge::get_identity_groups,
            ui_bridge::create_identity_group,
            ui_bridge::update_identity_group,
            ui_bridge::delete_identity_group,
            ui_bridge::create_identity,
            ui_bridge::update_identity,
            ui_bridge::delete_identity,
            ui_bridge::resolve_identity_injection,
            ui_bridge::import_identities,
            ui_bridge::export_identities_json,
            ui_bridge::import_identities_json,
            ui_bridge::resolve_interception,
            ui_bridge::get_scope,
            ui_bridge::add_scope_entry,
            ui_bridge::remove_scope_entry,
            ui_bridge::update_scope_entry,
            ui_bridge::import_scope_entries,
            ui_bridge::decoder_transform,
            ui_bridge::compare_text,
            ui_bridge::save_workspace,
            ui_bridge::get_workspace,
            ui_bridge::save_project,
            ui_bridge::tool_import_file,
            ui_bridge::tool_project_path,
            ui_bridge::open_in_repeater,
            ui_bridge::send_repeater_request,
            ui_bridge::cancel_repeater_request,
            ui_bridge::export_ca_certificate,
            ui_bridge::get_log_entries,
            ui_bridge::get_traffic_stats,
            ui_bridge::clear_log_entries,
            ui_bridge::list_plugins,
            ui_bridge::set_plugin_enabled,
            ui_bridge::jscout_get_config,
            ui_bridge::jscout_set_config,
            ui_bridge::jscout_get_status,
            ui_bridge::jscout_list_findings,
            ui_bridge::jscout_list_exchanges,
            ui_bridge::jscout_start_scan,
            ui_bridge::jscout_cancel_scan,
            ui_bridge::jscout_reset_scans,
            ui_bridge::flows_list,
            ui_bridge::flows_get,
            ui_bridge::flows_save,
            ui_bridge::flows_delete,
            ui_bridge::flows_list_runs,
            ui_bridge::flows_get_run,
            ui_bridge::flows_save_run,
            ui_bridge::flows_delete_runs,
            ui_bridge::flows_check_scope,
            ui_bridge::mcp_register_tools,
            ui_bridge::mcp_complete_call,
            ui_bridge::get_mcp_status,
            ui_bridge::regenerate_mcp_token,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Witness")
        .run(|app, event| {
            if let tauri::RunEvent::ExitRequested { code: None, api, .. } = &event {
                static FORWARDED_EXIT_REQUESTS: AtomicU8 = AtomicU8::new(0);
                if FORWARDED_EXIT_REQUESTS.fetch_add(1, Ordering::AcqRel) < 3 {
                    api.prevent_exit();
                    if let Err(error) = app.emit("witness-exit-requested", ()) {
                        tracing::warn!(%error, "failed to forward exit request to the UI");
                    }
                }
            }
            if let tauri::RunEvent::Exit = &event {
                project::discard_clean_working_copy_on_exit(&app.state::<AppState>());
            }
        });
}
