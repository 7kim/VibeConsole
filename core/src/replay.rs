//! v7.10 enhancement 18 (story 60): the hidden `--record FILE` writes one JSON line per
//! control event the session reads from the Akai and the Xbox controller: device, control,
//! value and milliseconds since the start. Control events only, never typed text. The replay
//! test feeds a recording back through the session's fakes.
use crate::Result;
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// v9 ticket 01: while a PIN is entered nothing is recorded.
pub static MUTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static RECORDING: OnceLock<Mutex<(std::fs::File, Instant)>> = OnceLock::new();

/// Starts recording into `path`, a new file: an existing one is never overwritten.
pub fn start(path: &Path) -> Result<()> {
    let file =
        std::fs::File::create_new(path).map_err(|e| format!("record: {}: {e}", path.display()))?;
    RECORDING
        .set(Mutex::new((file, Instant::now())))
        .map_err(|_| "record: already recording")?;
    Ok(())
}

fn record(device: &str, control: String, value: serde_json::Value, age: Duration) {
    let Some(recording) = RECORDING.get() else {
        return;
    };
    if MUTED.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let mut recording = recording.lock().unwrap_or_else(|e| e.into_inner());
    let ms = recording.1.elapsed().saturating_sub(age).as_millis() as u64;
    let line = serde_json::json!({"ms": ms, "device": device, "control": control, "value": value});
    // A developer aid: a full disk loses lines, never the session.
    let _ = writeln!(recording.0, "{line}");
}

/// One MIDI message as the session reads it: control is the status and first data byte in hex.
pub fn midi(message: [u8; 3]) {
    let control = format!("{:02X} {:02X}", message[0], message[1]);
    record("akai", control, message[2].into(), Duration::ZERO);
}

/// One Xbox input: a button or Share (1 down, 0 up), a trigger or stick axis (its position),
/// or `connected` (1 or 0). `age` is how long before now the session counts it: reports read
/// together keep their timing, and one with a wrong stamp counts as now.
pub fn xbox(control: String, value: f32, age: Duration) {
    record("xbox", control, f64::from(value).into(), age);
}

#[derive(Debug, PartialEq)]
pub enum Input {
    Midi([u8; 3]),
    Xbox(String, f32),
}

#[derive(Debug, PartialEq)]
pub struct Event {
    pub ms: u64,
    pub input: Input,
}

/// One recorded line back, or why it can't be read.
pub fn parse(line: &str) -> Result<Event> {
    let bad = |why: &str| format!("replay: {why}: {line}");
    let json: serde_json::Value = serde_json::from_str(line).map_err(|e| bad(&e.to_string()))?;
    let ms = json["ms"].as_u64().ok_or_else(|| bad("no ms"))?;
    let control = json["control"].as_str().ok_or_else(|| bad("no control"))?;
    let value = &json["value"];
    let input = match json["device"].as_str() {
        Some("akai") => {
            let bytes = (control.split(' '))
                .map(|b| u8::from_str_radix(b, 16).ok())
                .collect::<Option<Vec<_>>>();
            let data = value.as_u64().filter(|v| *v < 128);
            match (bytes.as_deref(), data) {
                (Some(&[status, id]), Some(data)) if status >= 0x80 && id < 128 => {
                    Input::Midi([status, id, data as u8])
                }
                _ => return Err(bad("not a MIDI message").into()),
            }
        }
        Some("xbox") => {
            let value = (value.as_f64())
                .filter(|v| (-1.0..=1.0).contains(v))
                .ok_or_else(|| bad("value out of -1 to 1"))?;
            Input::Xbox(control.into(), value as f32)
        }
        _ => return Err(bad("device is neither akai nor xbox").into()),
    };
    Ok(Event { ms, input })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recorded_line_reads_back_and_a_broken_one_is_refused() {
        let line = r#"{"ms":120,"device":"akai","control":"99 28","value":100}"#;
        let event = parse(line).unwrap();
        assert_eq!(event.ms, 120);
        assert_eq!(event.input, Input::Midi([0x99, 0x28, 100]));
        let line = r#"{"ms":5,"device":"xbox","control":"RightStickX","value":-0.5}"#;
        assert_eq!(
            parse(line).unwrap().input,
            Input::Xbox("RightStickX".into(), -0.5)
        );
        for broken in [
            "not json",
            r#"{"device":"akai","control":"99 28","value":1}"#,
            r#"{"ms":1,"device":"akai","control":"99","value":1}"#,
            r#"{"ms":1,"device":"akai","control":"19 28","value":1}"#,
            r#"{"ms":1,"device":"akai","control":"99 28","value":200}"#,
            r#"{"ms":1,"device":"xbox","control":"A","value":2}"#,
            r#"{"ms":1,"device":"keyboard","control":"A","value":1}"#,
        ] {
            assert!(parse(broken).is_err(), "{broken}");
        }
    }
}
