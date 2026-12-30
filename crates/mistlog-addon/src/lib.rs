mod format;
mod logging;
mod textures;

mod state;
mod ui;

mod addon {
    use std::ffi::c_char;

    use mistlog_core::constants::{ADDON_DIR_NAME, KEYBIND_TOGGLE_ID, QUICK_ACCESS_ID};
    use nexus::gui::{RenderType, register_render, render};
    use nexus::imgui::MenuItem;
    use nexus::keybind::register_keybind_with_string;
    use nexus::paths::{get_addon_dir, get_game_dir};
    use nexus::quick_access::{add_quick_access, add_quick_access_context_menu};
    use nexus::wnd_proc::register_wnd_proc;
    use nexus::{AddonFlags, UpdateProvider};

    use crate::logging;
    use crate::state::{self, AddonRuntime};
    use crate::textures::{
        TEX_QUICK_ACCESS, TEX_QUICK_ACCESS_HOVER, preload_quick_access_textures,
    };
    use crate::ui;

    const DEFAULT_TOGGLE_KEYBIND: &str = "ALT+SHIFT+L";
    const QUICK_ACCESS_MENU_ID: &str = "QA_MISTLOG_MENU";

    extern "C-unwind" fn on_toggle_keybind(_identifier: *const c_char, is_release: bool) {
        if !is_release {
            state::toggle_main();
        }
    }

    fn load() {
        logging::init_nexus_tracing();
        preload_quick_access_textures();

        let addon_dir = match get_addon_dir(ADDON_DIR_NAME) {
            Ok(dir) => dir,
            Err(err) => {
                tracing::error!(error = %err, "failed to resolve Nexus addon directory");
                return;
            }
        };
        let game_dir = get_game_dir().ok();

        let mut runtime = match AddonRuntime::start(addon_dir, game_dir) {
            Ok(rt) => rt,
            Err(err) => {
                tracing::error!(error = %err, "failed to start MistLog Tokio runtime");
                return;
            }
        };

        runtime.push_revert(register_wnd_proc(state::on_wnd_proc).into_inner());

        nexus::localization::set_translation(KEYBIND_TOGGLE_ID, "en", "Toggle MistLog");

        runtime.push_revert(
            register_keybind_with_string(
                KEYBIND_TOGGLE_ID,
                on_toggle_keybind,
                DEFAULT_TOGGLE_KEYBIND,
            )
            .into_inner(),
        );

        runtime.push_revert(
            add_quick_access(
                QUICK_ACCESS_ID,
                TEX_QUICK_ACCESS,
                TEX_QUICK_ACCESS_HOVER,
                KEYBIND_TOGGLE_ID,
                "Toggle MistLog",
            )
            .into_inner(),
        );

        runtime.push_revert(
            add_quick_access_context_menu(
                QUICK_ACCESS_MENU_ID,
                Some(QUICK_ACCESS_ID),
                render!(|ui| {
                    if MenuItem::new("Toggle MistLog").build(ui) {
                        state::toggle_main();
                    }
                    let dock_label = if state::is_summary_undocked() {
                        "Dock Encounter Summary"
                    } else {
                        "Undock Encounter Summary"
                    };
                    if MenuItem::new(dock_label).build(ui) {
                        if state::is_summary_undocked() {
                            state::dock_summary();
                        } else {
                            state::undock_summary();
                        }
                    }
                    if MenuItem::new("Settings").build(ui) {
                        state::toggle_settings();
                    }
                }),
            )
            .into_inner(),
        );

        runtime.push_revert(
            register_render(RenderType::Render, render!(|ui| ui::render_windows(ui))).into_inner(),
        );

        runtime.push_revert(
            register_render(
                RenderType::OptionsRender,
                render!(|ui| ui::render_options(ui)),
            )
            .into_inner(),
        );

        state::install_runtime(runtime);
        tracing::info!("MistLog loaded");
    }

    fn unload() {
        tracing::info!("Unloading MistLog");
        state::shutdown_runtime();
    }

    nexus::export! {
        name: "MistLog",
        signature: -0x4D49_5354,
        flags: AddonFlags::None,
        load,
        unload,
        provider: UpdateProvider::GitHub,
    }
}
