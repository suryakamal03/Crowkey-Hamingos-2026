use rodio::{source::Source, OutputStream, Sink};
use std::time::Duration;

#[allow(dead_code)]
pub(crate) fn play_beep() -> Result<(), String> {
    let (_stream, handle) = OutputStream::try_default()
        .map_err(|error| format!("default audio output: {error}"))?;
    let sink = Sink::try_new(&handle).map_err(|error| format!("audio sink: {error}"))?;
    let tone = rodio::source::SineWave::new(880.0)
        .take_duration(Duration::from_millis(120))
        .amplify(0.2);
    sink.append(tone);
    sink.sleep_until_end();
    Ok(())
}
