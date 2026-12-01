//! `cargo run -p jp_tv_core --example sync_check -- <video> <subs>…` — auto-sync on real audio.
use jp_tv_core::{subsync, subtitles};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let video = args.next().expect("video");
    for subs in args {
        let cues = subtitles::parse(&std::fs::read_to_string(&subs)?);
        let t = std::time::Instant::now();
        let result = subsync::auto_sync(&video, None, &cues, 30.0, 300.0, |_| {}).await?;
        println!("{subs}: offset {:+.2}s scale {:.4} confidence {:.1} confident {} ({:.1}s)",
            result.offset, result.scale, result.confidence, result.confident, t.elapsed().as_secs_f64());
    }
    Ok(())
}
