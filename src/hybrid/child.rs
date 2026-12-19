//! A resident decoder in its own address space. sherpa's bundled ONNX runtime
//! and whisper.cpp instantiate incompatible libstdc++ templates; linking both
//! into one binary can corrupt the heap at model startup. Anonymous pipes only:
//! no socket, transcript argv, inherited credential or audio on disk.
use super::wire::{read_frame, write_frame, MAX_SAMPLES, MAX_TEXT};
use anyhow::{bail, ensure, Context, Result};
use std::{
    io::{self, Read, Write},
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    time::{Duration, Instant},
};

struct Timed<T: AsRawFd> {
    io: T,
    end: Instant,
}
impl<T: AsRawFd> Timed<T> {
    fn new(io: T) -> io::Result<Self> {
        let fd = io.as_raw_fd();
        // SAFETY: fd is owned by io for this call; F_GETFL has no argument.
        let flag = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        // SAFETY: same owned descriptor, integer flags for F_SETFL.
        if flag < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flag | libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            io,
            end: Instant::now(),
        })
    }
    fn wait(&self, events: i16) -> io::Result<()> {
        loop {
            let left = self.end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let mut f = libc::pollfd {
                fd: self.io.as_raw_fd(),
                events,
                revents: 0,
            };
            let ms = left.as_millis().clamp(1, i32::MAX as u128) as i32;
            // SAFETY: f is one live, writable pollfd; no other item is referenced.
            let n = unsafe { libc::poll(&mut f, 1, ms) };
            if n > 0 {
                return Ok(());
            } // read/write reports HUP, ERR or EOF.
            if n < 0 {
                let e = io::Error::last_os_error();
                if e.kind() != io::ErrorKind::Interrupted {
                    return Err(e);
                }
            }
        }
    }
}
impl<T: AsRawFd + Read> Read for Timed<T> {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.io.read(dst) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => self.wait(libc::POLLIN)?,
                result => return result,
            }
        }
    }
}
impl<T: AsRawFd + Write> Write for Timed<T> {
    fn write(&mut self, src: &[u8]) -> io::Result<usize> {
        loop {
            match self.io.write(src) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => self.wait(libc::POLLOUT)?,
                result => return result,
            }
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        self.io.flush()
    }
}

struct Owned(Child);
impl Drop for Owned {
    fn drop(&mut self) {
        // Reap the exact child we launched, including a hung decoder.
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}
pub(super) struct LocalProcess {
    _child: Owned,
    input: Timed<ChildStdin>,
    output: Timed<ChildStdout>,
}
fn sibling() -> Result<PathBuf> {
    let name = if super::instance::packaged_name() {
        "voxtype-hybrid-zipformer"
    } else {
        "voxtype-zipformer"
    };
    // Never resolve a native audio consumer through PATH.
    Ok(std::env::current_exe()?.with_file_name(name))
}
impl LocalProcess {
    pub fn load(dir: &Path, threads: usize) -> Result<Self> {
        Self::load_at(dir, threads, &sibling()?)
    }
    fn load_at(dir: &Path, threads: usize, exe: &Path) -> Result<Self> {
        ensure!((1..=64).contains(&threads), "invalid decoder threads");
        let dir = std::path::absolute(dir)?;
        ensure!(dir.is_dir(), "model directory missing");
        let mut child = Owned(
            Command::new(exe)
                .arg(dir)
                .arg(threads.to_string())
                .env_clear()
                .current_dir("/")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .context("isolated local decoder not installed")?,
        );
        let input = Timed::new(child.0.stdin.take().context("decoder input unavailable")?)?;
        let output = Timed::new(
            child
                .0
                .stdout
                .take()
                .context("decoder output unavailable")?,
        )?;
        let mut this = Self {
            _child: child,
            input,
            output,
        };
        this.output.end = Instant::now() + Duration::from_secs(90);
        this.ack()?;
        Ok(this)
    }
    fn response(&mut self, max: usize) -> Result<(u8, Vec<u8>)> {
        read_frame(&mut self.output, max)?.context("isolated decoder closed")
    }
    fn ack(&mut self) -> Result<()> {
        ensure!(
            self.response(0)? == (b'R', Vec::new()),
            "invalid decoder acknowledgement"
        );
        Ok(())
    }
    fn send(&mut self, op: u8, bytes: &[u8], secs: u64) -> Result<()> {
        let end = Instant::now() + Duration::from_secs(secs);
        self.input.end = end;
        self.output.end = end;
        write_frame(&mut self.input, op, bytes)?;
        Ok(())
    }
    pub fn begin(&mut self) -> Result<()> {
        self.send(b'N', &[], 3)?;
        self.ack()
    }
    pub fn cancel(&mut self) -> Result<()> {
        self.send(b'X', &[], 3)?;
        self.ack()
    }
    pub fn accept(&mut self, pcm: &[f32]) -> Result<Option<String>> {
        ensure!(
            !pcm.is_empty() && pcm.len() <= MAX_SAMPLES && pcm.iter().all(|x| x.is_finite()),
            "invalid local audio block"
        );
        let bytes: Vec<_> = pcm.iter().flat_map(|x| x.to_le_bytes()).collect();
        self.send(b'A', &bytes, 15)?;
        match self.response(MAX_TEXT)? {
            (b'R', v) if v.is_empty() => Ok(None),
            (b'P', v) => Ok(Some(transcript(v)?)),
            _ => bail!("invalid decoder audio response"),
        }
    }
    pub fn finish(&mut self) -> Result<String> {
        self.send(b'F', &[], 30)?;
        let (op, v) = self.response(MAX_TEXT)?;
        ensure!(op == b'F', "invalid decoder final response");
        transcript(v)
    }
}
fn transcript(value: Vec<u8>) -> Result<String> {
    ensure!(!value.contains(&0), "invalid decoder string");
    String::from_utf8(value).context("invalid decoder encoding")
}
#[cfg(test)]
mod tests {
    #[test]
    fn decoder_text_must_be_utf8_without_nul() {
        assert!(super::transcript(vec![0xff]).is_err());
        assert!(super::transcript(b"a\0b".to_vec()).is_err());
        assert_eq!(
            super::transcript("中文 A".as_bytes().to_vec()).unwrap(),
            "中文 A"
        );
    }
    // This subprocess sees synthetic text/PCM only. It confirms the host
    // discards its environment and rejects malformed/oversized protocol replies.
    #[test]
    fn isolated_pipe_accepts_only_bounded_framed_utf8() {
        use std::{fs, os::unix::fs::PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("fixture");
        fs::write(
            &exe,
            r#"#!/usr/bin/python3
import os,struct,sys
assert 'HOME' not in os.environ and 'PATH' not in os.environ
i=sys.stdin.buffer; o=sys.stdout.buffer
def put(tag,data=b''):
    o.write(tag+struct.pack('<I',len(data))+data);o.flush()
def get():
    hdr=i.read(5)
    assert len(hdr)==5
    return hdr[:1],i.read(struct.unpack('<I',hdr[1:])[0])
put(b'R'); assert get()==(b'N',b'');put(b'R')
tag,data=get();assert tag==b'A' and data==struct.pack('<f',0.25);put(b'P','你好'.encode())
assert get()==(b'F',b'')
o.write(b'F'+struct.pack('<I',0xffffffff));o.flush()
"#,
        )
        .unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
        let mut p = super::LocalProcess::load_at(dir.path(), 2, &exe).unwrap();
        p.begin().unwrap();
        assert_eq!(p.accept(&[0.25]).unwrap().as_deref(), Some("你好"));
        assert!(p.finish().is_err());
    }
    #[test]
    fn unresponsive_anonymous_pipe_has_deadline() {
        use std::{
            fs::File,
            io::Read,
            os::fd::FromRawFd,
            time::{Duration, Instant},
        };
        let mut fds = [-1; 2];
        // SAFETY: pipe writes two fds into the two-element array on success.
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        // SAFETY: each returned owned fd is used exactly once.
        let (r, _w) = unsafe { (File::from_raw_fd(fds[0]), File::from_raw_fd(fds[1])) };
        let mut read = super::Timed::new(r).unwrap();
        read.end = Instant::now() + Duration::from_millis(15);
        let err = read.read_exact(&mut [0]).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    }
}
