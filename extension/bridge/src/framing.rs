//! Framing for both hops: Chrome Native Messaging (4-byte native-endian length, then JSON) and
//! the sockets (one JSON object per `\n`-terminated line). Both readers enforce a size limit
//! before allocating the message.

use std::io::{self, BufRead, Read, Write};

/// Reads one Native Messaging frame. `Ok(None)` on a clean end of input (Chrome closed the port).
pub fn read_frame<R: Read>(r: &mut R, max: usize) -> io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let n = u32::from_ne_bytes(len) as usize;
    if n > max {
        // Skip the body without buffering it, so the next frame still lines up.
        io::copy(&mut r.take(n as u64), &mut io::sink())?;
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame too large",
        ));
    }
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf)?;
    Ok(Some(buf))
}

/// Writes one Native Messaging frame and flushes.
pub fn write_frame<W: Write>(w: &mut W, body: &[u8]) -> io::Result<()> {
    let n = u32::try_from(body.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "frame too large"))?;
    w.write_all(&n.to_ne_bytes())?;
    w.write_all(body)?;
    w.flush()
}

/// Result of reading one line from a socket.
#[derive(Debug, PartialEq, Eq)]
pub enum Line {
    Data(Vec<u8>),
    /// The line was longer than the limit. The rest of it was discarded up to the next `\n`.
    TooLong,
    Eof,
}

/// Reads one `\n`-terminated line, without the `\n`, refusing to buffer more than `max` bytes.
pub fn read_line_limited<R: BufRead>(r: &mut R, max: usize) -> io::Result<Line> {
    let mut out = Vec::new();
    let mut too_long = false;
    loop {
        let (consumed, done) = {
            let buf = match r.fill_buf() {
                Ok(b) => b,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            if buf.is_empty() {
                return Ok(if out.is_empty() && !too_long {
                    Line::Eof
                } else if too_long {
                    Line::TooLong
                } else {
                    // A final line without `\n` is still a line.
                    Line::Data(out)
                });
            }
            match buf.iter().position(|&b| b == b'\n') {
                Some(i) => {
                    if !too_long {
                        if out.len() + i > max {
                            too_long = true;
                        } else {
                            out.extend_from_slice(&buf[..i]);
                        }
                    }
                    (i + 1, true)
                }
                None => {
                    if !too_long {
                        if out.len() + buf.len() > max {
                            too_long = true;
                            out.clear();
                        } else {
                            out.extend_from_slice(buf);
                        }
                    }
                    (buf.len(), false)
                }
            }
        };
        r.consume(consumed);
        if done {
            return Ok(if too_long {
                Line::TooLong
            } else {
                Line::Data(out)
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufReader, Cursor};

    #[test]
    fn frame_round_trip() {
        let mut buf = Vec::new();
        write_frame(&mut buf, br#"{"a":1}"#).unwrap();
        let mut c = Cursor::new(buf);
        assert_eq!(read_frame(&mut c, 100).unwrap().unwrap(), br#"{"a":1}"#);
        assert_eq!(read_frame(&mut c, 100).unwrap(), None);
    }

    #[test]
    fn frame_over_limit_is_refused_before_allocation() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&(10_000_000u32).to_ne_bytes());
        let mut c = Cursor::new(buf);
        assert!(read_frame(&mut c, 1024).is_err());
    }

    #[test]
    fn lines_and_limits() {
        let data = b"short\nthis-line-is-too-long\nok\nlast".to_vec();
        let mut r = BufReader::with_capacity(4, Cursor::new(data));
        assert_eq!(
            read_line_limited(&mut r, 8).unwrap(),
            Line::Data(b"short".to_vec())
        );
        assert_eq!(read_line_limited(&mut r, 8).unwrap(), Line::TooLong);
        assert_eq!(
            read_line_limited(&mut r, 8).unwrap(),
            Line::Data(b"ok".to_vec())
        );
        assert_eq!(
            read_line_limited(&mut r, 8).unwrap(),
            Line::Data(b"last".to_vec())
        );
        assert_eq!(read_line_limited(&mut r, 8).unwrap(), Line::Eof);
    }
}
