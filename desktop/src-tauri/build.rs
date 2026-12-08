fn main() {
    tauri_build::try_build(
        tauri_build::Attributes::new()
            // EXPERIMENTAL (src/web_window.rs): the commands a streaming page in
            // the web window may call, and nothing else. Granted to that window
            // and those sites only, in capabilities/web-window.json.
            .plugin(
                "kotoba-web",
                tauri_build::InlinedPlugin::new()
                    .commands(&["lookup", "furigana", "parse_subtitles", "mine", "languages", "translate", "show_kotoba", "coverage", "log"])
                    .default_permission(tauri_build::DefaultPermissionRule::AllowAllCommands),
            ),
    )
    .expect("failed to run tauri-build");
}
