pub mod absence;
pub mod agy;
pub mod app;
pub mod capture;
pub mod digest;
pub mod event;
pub mod floating;
pub mod hotkey;
pub mod install;
pub mod launch;
pub mod mascot;
pub mod media;
pub mod meeting;
pub mod panel;
pub mod peer;
pub mod relay;
pub mod screen;
pub mod server;
pub mod settings;
pub mod state;
pub mod surroundings;
pub mod tab;
pub mod tool;
pub mod update;
pub mod window;

pub fn run() {
    tauri::Builder::default()
        // Registered first: a second copy ends before it touches anything.
        .plugin(tauri_plugin_single_instance::init(|_, _, _| {}))
        .plugin(tauri_plugin_notification::init())
        // Only for `update.rs`: no page has a permission for its commands.
        .plugin(tauri_plugin_updater::Builder::new().build())
        // Each also needs its name in `build.rs` and in the capability of the page that uses it.
        .invoke_handler(tauri::generate_handler![
            app::hitbox,
            app::hold,
            app::cross,
            app::clicked,
            app::bell,
            app::snooze,
            app::mute,
            app::quit,
            app::summarized,
            app::sessions,
            panel::ready,
            panel::custom_mascot,
            panel::set_home,
            panel::set_throw_record,
            panel::meet,
            panel::open_settings,
            panel::reset_home,
            panel::panel,
            panel::change_settings,
            panel::pick_picture,
            panel::draft_picture,
            panel::clear_draft,
            panel::add_mascot,
            panel::remove_mascot,
            panel::hook_status,
            panel::set_hooks,
            panel::last_events,
            panel::agy_status,
            panel::set_agy,
            panel::demo,
            panel::open_releases,
        ])
        .setup(|app| app::start(app))
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                app::shutdown(app);
            }
        });
}
