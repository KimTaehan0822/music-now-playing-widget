//! Prints the playing song until you press Ctrl+C: `cargo run -p music-now-playing --example print`

use music_now_playing::{Event, Watcher};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let _watcher = Watcher::start(
        |_app_id| true,
        |event| {
            if let Event::Song(song) = event {
                println!("{song:#?}");
            }
        },
    )?;
    loop {
        std::thread::park();
    }
}
