//! Headless check of the mpv IPC + mining path:
//! `cargo run -p jp_tv_core --example mine_check -- <video-with-subs> <out-dir>`
use std::path::PathBuf;
use std::time::Duration;

use jp_tv_core::mining;
use jp_tv_core::mpv::MpvIpc;
use serde_json::json;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let video = args.next().expect("video path");
    let out = PathBuf::from(args.next().expect("out dir"));
    std::fs::create_dir_all(&out)?;
    let socket = jp_tv_core::mpv::new_socket_path();
    let _ = std::fs::remove_file(&socket);

    let mut child = std::process::Command::new("mpv")
        .args(["--pause", "--ao=null", "--vo=null", "--sid=1"])
        .arg(format!("--input-ipc-server={}", socket.display()))
        .arg(&video)
        .spawn()?;

    let mut ipc = None;
    for _ in 0..50 {
        if let Ok(connected) = MpvIpc::connect(&socket).await {
            ipc = Some(connected);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let Some(mut ipc) = ipc else {
        child.kill().ok();
        anyhow::bail!("mpv never opened its IPC socket");
    };
    ipc.bind_mine_key().await?;
    println!("bound mine key");
    ipc.command(json!(["keypress", jp_tv_core::mpv::MINE_KEY])).await?;
    let event = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let event = ipc.next_event().await?.expect("mpv exited");
            if event["event"] == "client-message" {
                return anyhow::Ok(event);
            }
        }
    })
    .await??;
    println!("mine key event: {event}");
    ipc.command(json!(["seek", 2.0, "absolute", "exact"])).await?;
    tokio::time::sleep(Duration::from_millis(800)).await;
    println!("subtitle: {:?}", ipc.current_subtitle().await?);

    let outcome = mining::mine(&socket, &out.join("media"), Some("check".into())).await?;
    println!("{}", serde_json::to_string_pretty(&outcome)?);

    ipc.command(json!(["seek", 3.7, "absolute", "exact"])).await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    println!("between lines: {:?}", ipc.current_subtitle().await?.map(|s| s.text));

    let exported = mining::export(&[outcome.card], &out.join("media"), &out)?;
    println!("exported to {}", exported.display());

    ipc.quit().await.ok();
    child.wait()?;
    Ok(())
}
