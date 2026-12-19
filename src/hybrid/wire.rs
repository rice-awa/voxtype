use std::io::{self, Read, Write};

pub const MAX_TEXT: usize = 256 * 1024;
pub const MAX_SAMPLES: usize = 3200;

pub fn invalid() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

pub fn read_frame(r: &mut impl Read, max: usize) -> io::Result<Option<(u8, Vec<u8>)>> {
    let mut h = [0u8; 5];
    loop {
        match r.read(&mut h[..1]) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    r.read_exact(&mut h[1..])?;
    let len = u32::from_le_bytes(h[1..].try_into().unwrap()) as usize;
    if len > max || len > MAX_TEXT {
        return Err(invalid());
    }
    let mut data = vec![0; len];
    r.read_exact(&mut data)?;
    Ok(Some((h[0], data)))
}

pub fn write_frame(w: &mut impl Write, kind: u8, payload: &[u8]) -> io::Result<()> {
    if payload.len() > MAX_TEXT {
        return Err(invalid());
    }
    w.write_all(&[kind])?;
    w.write_all(&(payload.len() as u32).to_le_bytes())?;
    w.write_all(payload)?;
    w.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framing_rejects_truncation_and_oversize() {
        let mut data = Vec::new();
        write_frame(&mut data, b'P', "你好".as_bytes()).unwrap();
        assert_eq!(
            read_frame(&mut &data[..], MAX_TEXT).unwrap(),
            Some((b'P', "你好".as_bytes().to_vec()))
        );
        assert!(read_frame(&mut &data[..], 1).is_err());
        assert!(read_frame(&mut &data[..7], MAX_TEXT).is_err());
        assert!(read_frame(&mut &[b'F'][..], MAX_TEXT).is_err());
        assert!(read_frame(&mut &[][..], MAX_TEXT).unwrap().is_none());
    }
}
