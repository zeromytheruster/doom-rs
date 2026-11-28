#[cfg(windows)]
pub fn play(name: &str) {
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;
    use winapi::um::playsoundapi::{PlaySoundW, SND_ASYNC, SND_FILENAME, SND_NODEFAULT};

    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("assets")
        .join("sounds")
        .join(format!("{name}.wav"));
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    unsafe {
        // PlaySound loads the file before returning; async playback avoids
        // blocking the 35 Hz game loop.
        PlaySoundW(
            wide.as_ptr(),
            std::ptr::null_mut(),
            SND_ASYNC | SND_FILENAME | SND_NODEFAULT,
        );
    }
}

#[cfg(not(windows))]
pub fn play(_name: &str) {}

#[cfg(test)]
mod tests {
    #[test]
    fn every_game_sound_is_a_valid_wav() {
        for name in [
            "pistol",
            "pistol_hit",
            "pistol_kill",
            "pickup",
            "hurt",
            "death",
        ] {
            let path = format!("{}/assets/sounds/{name}.wav", env!("CARGO_MANIFEST_DIR"));
            let data = std::fs::read(path).expect("sound effect file should exist");
            assert!(data.len() > 44, "WAV should contain audio samples");
            assert_eq!(&data[0..4], b"RIFF");
            assert_eq!(&data[8..12], b"WAVE");
        }
    }
}
