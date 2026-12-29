# music-now-playing

Tells which song is playing on Windows 10 (1809+) and 11, whatever the player: title, artist, album, cover,
position and colors picked from the cover. Used by Music Now Playing Widget.

```rust
use music_now_playing::{Event, TitleProgram, Watcher};

let watcher = Watcher::start(
    |app_id| !app_id.contains("chrome"), // which apps may show
    |event| match event {
        Event::Song(song) if song.playing => println!("{} - {}", song.title, song.artist),
        Event::Song(_) => println!("nothing playing"),
        Event::AppSeen(_) => {}
    },
)?;

// For players that don't report to Windows: read "Title - Artist" from the window title.
watcher.set_title_programs(vec![TitleProgram { name: "foobar2000".into(), artist_first: false }]);
```

Watching stops when the process ends. Try it with `cargo run -p music-now-playing --example print`.
