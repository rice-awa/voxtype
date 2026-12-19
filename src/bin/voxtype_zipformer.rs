//! Private subprocess; intentionally do not import the voxtype library or Whisper.
#[allow(dead_code)]
#[path = "../hybrid/local.rs"]
mod model;
#[path = "voxtype_zipformer/native.rs"]
mod native;
#[path = "../hybrid/wire.rs"]
mod wire;

use anyhow::{ensure, Result};
use std::{io, path::PathBuf};
use wire::{read_frame, write_frame, MAX_SAMPLES};

fn run() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let path = PathBuf::from(args.next().ok_or_else(wire::invalid)?);
    let threads = args.next().ok_or_else(wire::invalid)?;
    let threads: usize = threads.to_str().ok_or_else(wire::invalid)?.parse()?;
    ensure!(args.next().is_none() && path.is_absolute(), "arguments");
    let input = io::stdin().lock();
    let output = io::stdout().lock();
    serve(
        &native::LocalRecognizer::load(&path, threads)?,
        input,
        output,
    )
}

fn serve(
    engine: &native::LocalRecognizer,
    mut input: impl io::Read,
    mut output: impl io::Write,
) -> Result<()> {
    let mut session = None;
    write_frame(&mut output, b'R', &[])?;
    while let Some((kind, data)) = read_frame(&mut input, MAX_SAMPLES * 4)? {
        match kind {
            b'N' if data.is_empty() && session.is_none() => {
                session = Some(engine.session()?);
                write_frame(&mut output, b'R', &[])?;
            }
            b'A' if !data.is_empty() && data.len() % 4 == 0 => {
                let stream = session.as_mut().ok_or_else(wire::invalid)?;
                let samples: Vec<_> = data
                    .chunks_exact(4)
                    .map(|s| f32::from_le_bytes(s.try_into().unwrap()))
                    .collect();
                ensure!(samples.iter().all(|s| s.is_finite()), "sample");
                if let Some(text) = stream.accept(&samples)? {
                    write_frame(&mut output, b'P', text.as_bytes())?;
                } else {
                    write_frame(&mut output, b'R', &[])?;
                }
            }
            b'F' if data.is_empty() => {
                let text = session.take().ok_or_else(wire::invalid)?.finish()?;
                write_frame(&mut output, b'F', text.as_bytes())?;
            }
            b'X' if data.is_empty() && session.is_some() => {
                session = None;
                write_frame(&mut output, b'R', &[])?;
            }
            b'Q' if data.is_empty() => break,
            _ => return Err(wire::invalid().into()),
        }
    }
    Ok(())
}

fn main() -> std::process::ExitCode {
    if run().is_ok() {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires the official public model fixture"]
    fn rejects_terminal_frame_without_session() -> Result<()> {
        let dir = PathBuf::from(
            std::env::var_os("VOXTYPE_TEST_ZIPFORMER_DIR").ok_or_else(wire::invalid)?,
        );
        let engine = native::LocalRecognizer::load(&dir, 4)?;
        let mut input = Vec::new();
        write_frame(&mut input, b'F', &[])?;
        let mut output = Vec::new();
        assert!(serve(&engine, &input[..], &mut output).is_err());
        assert_eq!(read_frame(&mut &output[..], 0)?, Some((b'R', vec![])));
        Ok(())
    }
}
