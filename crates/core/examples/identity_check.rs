//! `cargo run -p jp_tv_core --example identity_check` — live ID resolution.
use jp_tv_core::identity::{resolve, MediaIdentity};

#[tokio::main]
async fn main() {
    let cases = vec![
        MediaIdentity::from_stremio("series", "kitsu:1376", Some("kitsu:1376:1"), "Death Note"),
        MediaIdentity::from_stremio("series", "tt0877057", Some("tt0877057:1:1"), "Death Note"),
        MediaIdentity::from_stremio("series", "tt2560140", Some("tt2560140:3:5"), "Attack on Titan"),
        MediaIdentity::from_stremio("movie", "tt0245429", None, "Spirited Away"),
        MediaIdentity::from_stremio("series", "tt10795658", Some("tt10795658:1:1"), "Alice in Borderland"),
        MediaIdentity::from_filename("[Group] Sousou no Frieren - 05 (1080p) [ABCD].mkv"),
        MediaIdentity::from_filename("Death Note - 01x01.mkv"),
    ];
    for case in cases {
        let before = case.label();
        let r = resolve(case).await;
        println!("{before:<45} → {:?} {} | anilist {:?} mal {:?} kitsu {:?} tmdb {:?} imdb {:?}",
            r.kind, r.label(), r.anilist, r.mal, r.kitsu, r.tmdb, r.imdb);
    }
}
