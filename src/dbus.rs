//! Just enough D-Bus for Chathub's light and dark: the wire format (a message's length and header,
//! values in a body skipped or copied by their signature, the few messages Chathub writes itself),
//! the EXTERNAL handshake from either side, sockets that carry file descriptors, and a small
//! blocking client. `appearance.rs` watches the desktop's color scheme with it, `busproxy.rs`
//! stands between the apps and the session bus with it.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

pub const METHOD_CALL: u8 = 1;
pub const METHOD_RETURN: u8 = 2;
pub const ERROR: u8 = 3;
pub const SIGNAL: u8 = 4;
pub const NO_REPLY_EXPECTED: u8 = 1;

pub const BUS: &str = "org.freedesktop.DBus";
pub const BUS_PATH: &str = "/org/freedesktop/DBus";

/// The bus refuses longer messages (the spec's limit).
const MAX_MESSAGE: usize = 128 << 20;
/// File descriptors in one read: dbus-broker sends at most 253 with a message.
const MAX_FDS: usize = 253;
const MAX_DEPTH: u32 = 64;

const F_PATH: u8 = 1;
const F_INTERFACE: u8 = 2;
const F_MEMBER: u8 = 3;
const F_ERROR_NAME: u8 = 4;
const F_REPLY_SERIAL: u8 = 5;
const F_DESTINATION: u8 = 6;
const F_SENDER: u8 = 7;
const F_SIGNATURE: u8 = 8;
const F_UNIX_FDS: u8 = 9;

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("D-Bus: {what}"))
}

fn align(n: usize, to: usize) -> usize {
    n.div_ceil(to) * to
}

/// A message's header: who it is from and to, what it is, and where its body starts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Header {
    pub big_endian: bool,
    pub kind: u8,
    pub flags: u8,
    pub serial: u32,
    pub path: Option<String>,
    pub interface: Option<String>,
    pub member: Option<String>,
    pub error_name: Option<String>,
    pub reply_serial: Option<u32>,
    pub destination: Option<String>,
    pub sender: Option<String>,
    pub signature: String,
    pub unix_fds: u32,
    /// Offset of the body in the message.
    pub body: usize,
}

impl Header {
    pub fn is(&self, interface: &str, member: &str) -> bool {
        self.interface.as_deref() == Some(interface) && self.member.as_deref() == Some(member)
    }
}

/// A whole message and the file descriptors that came with it.
#[derive(Debug)]
pub struct Message {
    pub header: Header,
    pub bytes: Vec<u8>,
    pub fds: Vec<OwnedFd>,
}

impl Message {
    pub fn body(&self) -> Rd<'_> {
        Rd {
            b: &self.bytes,
            pos: self.header.body,
            big: self.header.big_endian,
            depth: 0,
        }
    }

    /// The first strings of the body, when its signature starts with that many of them.
    pub fn strings(&self, n: usize) -> Option<Vec<String>> {
        let sig = self.header.signature.as_bytes();
        if sig.len() < n || sig[..n].iter().any(|&c| c != b's') {
            return None;
        }
        let mut r = self.body();
        (0..n)
            .map(|_| r.string().ok().map(str::to_string))
            .collect()
    }
}

/// The length of the message at the start of `buf`, once its fixed header is there.
pub fn message_len(buf: &[u8]) -> io::Result<Option<usize>> {
    if buf.len() < 16 {
        return Ok(None);
    }
    let big = match buf[0] {
        b'l' => false,
        b'B' => true,
        _ => return Err(bad("unknown byte order")),
    };
    let at = |i: usize| {
        let b = [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]];
        (if big {
            u32::from_be_bytes(b)
        } else {
            u32::from_le_bytes(b)
        }) as usize
    };
    let total = align(16 + at(12), 8) + at(4);
    if total > MAX_MESSAGE {
        return Err(bad("message too long"));
    }
    Ok(Some(total))
}

pub fn parse(bytes: &[u8]) -> io::Result<Header> {
    let len = message_len(bytes)?.ok_or_else(|| bad("short message"))?;
    if bytes.len() < len {
        return Err(bad("short message"));
    }
    let mut r = Rd {
        b: bytes,
        pos: 12,
        big: bytes[0] == b'B',
        depth: 0,
    };
    let mut h = Header {
        big_endian: r.big,
        kind: bytes[1],
        flags: bytes[2],
        ..Header::default()
    };
    r.pos = 8;
    h.serial = r.u32()?;
    let fields_end = 16 + r.u32()? as usize;
    if fields_end > len {
        return Err(bad("header fields past the end"));
    }
    while r.pos < fields_end {
        r.align(8)?;
        if r.pos >= fields_end {
            break;
        }
        let code = r.u8()?;
        let sig = r.signature()?.to_string();
        match (code, sig.as_str()) {
            (F_PATH, "o") => h.path = Some(r.string()?.into()),
            (F_INTERFACE, "s") => h.interface = Some(r.string()?.into()),
            (F_MEMBER, "s") => h.member = Some(r.string()?.into()),
            (F_ERROR_NAME, "s") => h.error_name = Some(r.string()?.into()),
            (F_DESTINATION, "s") => h.destination = Some(r.string()?.into()),
            (F_SENDER, "s") => h.sender = Some(r.string()?.into()),
            (F_SIGNATURE, "g") => h.signature = r.signature()?.into(),
            (F_REPLY_SERIAL, "u") => h.reply_serial = Some(r.u32()?),
            (F_UNIX_FDS, "u") => h.unix_fds = r.u32()?,
            _ => r.skip(&sig)?,
        }
    }
    h.body = align(fields_end, 8);
    Ok(h)
}

/// The length of the first complete type in a signature.
fn first_type(sig: &[u8]) -> io::Result<usize> {
    match sig.first() {
        None => Err(bad("empty signature")),
        Some(b'a') => Ok(1 + first_type(&sig[1..])?),
        Some(&open @ (b'(' | b'{')) => {
            let close = if open == b'(' { b')' } else { b'}' };
            if sig.get(1) == Some(&close) {
                return Err(bad("empty struct"));
            }
            let mut i = 1;
            while sig.get(i) != Some(&close) {
                if i >= sig.len() {
                    return Err(bad("unclosed signature"));
                }
                i += first_type(&sig[i..])?;
            }
            Ok(i + 1)
        }
        Some(_) => Ok(1),
    }
}

/// The complete types of a signature, in order.
pub fn types(sig: &str) -> io::Result<Vec<&str>> {
    let mut out = Vec::new();
    let mut rest = sig;
    while !rest.is_empty() {
        let n = first_type(rest.as_bytes())?;
        out.push(&rest[..n]);
        rest = &rest[n..];
    }
    Ok(out)
}

fn alignment(t: u8) -> usize {
    match t {
        b'n' | b'q' => 2,
        b'b' | b'i' | b'u' | b'h' | b's' | b'o' | b'a' => 4,
        b'x' | b't' | b'd' | b'(' | b'{' => 8,
        _ => 1,
    }
}

/// Reads values from a message, aligned as they are on the wire (offsets count from the start of
/// the message).
pub struct Rd<'a> {
    b: &'a [u8],
    pos: usize,
    big: bool,
    depth: u32,
}

impl<'a> Rd<'a> {
    pub fn pos(&self) -> usize {
        self.pos
    }

    pub fn align(&mut self, to: usize) -> io::Result<()> {
        self.pos = align(self.pos, to);
        if self.pos > self.b.len() {
            return Err(bad("value past the end"));
        }
        Ok(())
    }

    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        let end = self.pos.checked_add(n).ok_or_else(|| bad("overflow"))?;
        let s = self
            .b
            .get(self.pos..end)
            .ok_or_else(|| bad("value past the end"))?;
        self.pos = end;
        Ok(s)
    }

    pub fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }

    pub fn u32(&mut self) -> io::Result<u32> {
        self.align(4)?;
        let s = self.take(4)?;
        let b = [s[0], s[1], s[2], s[3]];
        Ok(if self.big {
            u32::from_be_bytes(b)
        } else {
            u32::from_le_bytes(b)
        })
    }

    /// An 8-byte value (`x`, `t`, `d`) as its bits.
    pub fn u64(&mut self) -> io::Result<u64> {
        self.align(8)?;
        let s = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(s);
        Ok(if self.big {
            u64::from_be_bytes(a)
        } else {
            u64::from_le_bytes(a)
        })
    }

    pub fn string(&mut self) -> io::Result<&'a str> {
        let n = self.u32()? as usize;
        let s = self.take(n + 1)?;
        std::str::from_utf8(&s[..n]).map_err(|_| bad("string is not UTF-8"))
    }

    pub fn signature(&mut self) -> io::Result<&'a str> {
        let n = self.u8()? as usize;
        let s = self.take(n + 1)?;
        std::str::from_utf8(&s[..n]).map_err(|_| bad("signature is not UTF-8"))
    }

    /// Steps over one value of the complete type `t`.
    pub fn skip(&mut self, t: &str) -> io::Result<()> {
        self.copy(t, None)
    }

    /// Steps over one value of type `t`, writing it to `out` (little-endian, realigned) if given.
    pub fn copy(&mut self, t: &str, mut out: Option<&mut Wr>) -> io::Result<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(bad("values nested too deep"));
        }
        let tb = t.as_bytes();
        // One complete type: a header field's signature comes straight off the wire.
        if first_type(tb)? != tb.len() {
            return Err(bad("not one complete type"));
        }
        let c = tb[0];
        match c {
            b'y' => {
                let v = self.u8()?;
                if let Some(o) = out {
                    o.u8(v);
                }
            }
            b'n' | b'q' => {
                self.align(2)?;
                let s = self.take(2)?;
                let v = if self.big {
                    u16::from_be_bytes([s[0], s[1]])
                } else {
                    u16::from_le_bytes([s[0], s[1]])
                };
                if let Some(o) = out {
                    o.pad(2);
                    o.b.extend(v.to_le_bytes());
                }
            }
            b'b' | b'i' | b'u' | b'h' => {
                let v = self.u32()?;
                if let Some(o) = out {
                    o.u32(v);
                }
            }
            b'x' | b't' | b'd' => {
                let v = self.u64()?;
                if let Some(o) = out {
                    o.pad(8);
                    o.b.extend(v.to_le_bytes());
                }
            }
            b's' | b'o' => {
                let s = self.string()?;
                if let Some(o) = out {
                    o.string(s);
                }
            }
            b'g' => {
                let s = self.signature()?;
                if let Some(o) = out {
                    o.signature(s);
                }
            }
            b'v' => {
                let sig = self.signature()?;
                if types(sig)?.len() != 1 {
                    return Err(bad("variant of more than one type"));
                }
                if let Some(o) = out.as_deref_mut() {
                    o.signature(sig);
                }
                self.copy(sig, out)?;
            }
            b'a' => {
                let n = self.u32()? as usize;
                let elem = &t[1..];
                self.align(alignment(elem.as_bytes()[0]))?;
                let end = self.pos.checked_add(n).ok_or_else(|| bad("overflow"))?;
                if end > self.b.len() {
                    return Err(bad("array past the end"));
                }
                match out {
                    None => self.pos = end,
                    Some(o) => {
                        let at = o.array_start(elem);
                        while self.pos < end {
                            let before = self.pos;
                            self.copy(elem, Some(o))?;
                            if self.pos == before {
                                return Err(bad("array element of no size"));
                            }
                        }
                        o.array_end(at);
                    }
                }
            }
            b'(' | b'{' => {
                self.align(8)?;
                if let Some(o) = out.as_deref_mut() {
                    o.pad(8);
                }
                for inner in types(&t[1..t.len() - 1])? {
                    self.copy(inner, out.as_deref_mut())?;
                }
            }
            _ => return Err(bad("unknown type")),
        }
        self.depth -= 1;
        Ok(())
    }
}

/// Writes values little-endian. Offsets count from wherever the buffer will start in a message,
/// which must be a multiple of 8 (a body is).
#[derive(Default)]
pub struct Wr {
    pub b: Vec<u8>,
}

impl Wr {
    pub fn pad(&mut self, to: usize) {
        while self.b.len() % to != 0 {
            self.b.push(0);
        }
    }
    pub fn u8(&mut self, v: u8) {
        self.b.push(v);
    }
    pub fn u32(&mut self, v: u32) {
        self.pad(4);
        self.b.extend(v.to_le_bytes());
    }
    pub fn string(&mut self, s: &str) {
        self.u32(s.len() as u32);
        self.b.extend(s.as_bytes());
        self.b.push(0);
    }
    pub fn signature(&mut self, s: &str) {
        self.u8(s.len() as u8);
        self.b.extend(s.as_bytes());
        self.b.push(0);
    }
    /// A variant holding a u32 or a string.
    pub fn variant(&mut self, v: &Value) {
        match v {
            Value::U32(n) => {
                self.signature("u");
                self.u32(*n);
            }
            Value::Str(s) => {
                self.signature("s");
                self.string(s);
            }
        }
    }
    /// Starts an array of `elem`: returns where its length goes, for `array_end`.
    pub fn array_start(&mut self, elem: &str) -> (usize, usize) {
        self.u32(0);
        let len_at = self.b.len() - 4;
        self.pad(alignment(elem.as_bytes()[0]));
        (len_at, self.b.len())
    }
    pub fn array_end(&mut self, (len_at, start): (usize, usize)) {
        let n = (self.b.len() - start) as u32;
        self.b[len_at..len_at + 4].copy_from_slice(&n.to_le_bytes());
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    U32(u32),
    Str(String),
}

/// What a message Chathub writes says about itself.
#[derive(Default)]
pub struct Out<'a> {
    pub kind: u8,
    pub flags: u8,
    pub serial: u32,
    pub path: Option<&'a str>,
    pub interface: Option<&'a str>,
    pub member: Option<&'a str>,
    pub error_name: Option<&'a str>,
    pub reply_serial: Option<u32>,
    pub destination: Option<&'a str>,
    pub sender: Option<&'a str>,
    pub signature: &'a str,
    pub unix_fds: u32,
}

pub fn build(h: &Out, body: &[u8]) -> Vec<u8> {
    let mut w = Wr::default();
    w.b.extend([b'l', h.kind, h.flags, 1]);
    w.u32(body.len() as u32);
    w.u32(h.serial);
    w.u32(0);
    let field = |w: &mut Wr, code: u8, sig: &str| {
        w.pad(8);
        w.u8(code);
        w.signature(sig);
    };
    for (code, sig, v) in [
        (F_PATH, "o", h.path),
        (F_INTERFACE, "s", h.interface),
        (F_MEMBER, "s", h.member),
        (F_ERROR_NAME, "s", h.error_name),
        (F_DESTINATION, "s", h.destination),
        (F_SENDER, "s", h.sender),
    ] {
        if let Some(v) = v {
            field(&mut w, code, sig);
            w.string(v);
        }
    }
    if let Some(r) = h.reply_serial {
        field(&mut w, F_REPLY_SERIAL, "u");
        w.u32(r);
    }
    if !h.signature.is_empty() {
        field(&mut w, F_SIGNATURE, "g");
        w.signature(h.signature);
    }
    if h.unix_fds > 0 {
        field(&mut w, F_UNIX_FDS, "u");
        w.u32(h.unix_fds);
    }
    let fields = (w.b.len() - 16) as u32;
    w.b[12..16].copy_from_slice(&fields.to_le_bytes());
    w.pad(8);
    w.b.extend(body);
    w.b
}

/// A body of strings.
pub fn strings(items: &[&str]) -> Vec<u8> {
    let mut w = Wr::default();
    for s in items {
        w.string(s);
    }
    w.b
}

// ---- sockets ------------------------------------------------------------------------------------

/// Reads what is there into `buf`, and queues the file descriptors that came with it.
pub fn recv(fd: RawFd, buf: &mut [u8], fds: &mut VecDeque<OwnedFd>) -> io::Result<usize> {
    let space = unsafe { libc::CMSG_SPACE((MAX_FDS * size_of::<libc::c_int>()) as u32) } as usize;
    let mut control = vec![0u64; space.div_ceil(8)];
    let mut iov = libc::iovec {
        iov_base: buf.as_mut_ptr().cast(),
        iov_len: buf.len(),
    };
    // SAFETY: msghdr points at live buffers of the given sizes for the call's duration; the
    // kernel fills at most those.
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = control.as_mut_ptr().cast();
    msg.msg_controllen = space as _;
    let n = loop {
        let n = unsafe { libc::recvmsg(fd, &mut msg, libc::MSG_CMSG_CLOEXEC) };
        if n >= 0 {
            break n as usize;
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    };
    // SAFETY: the CMSG_* walk stays within msg_controllen, as the kernel wrote it.
    unsafe {
        let mut c = libc::CMSG_FIRSTHDR(&msg);
        while !c.is_null() {
            if (*c).cmsg_level == libc::SOL_SOCKET && (*c).cmsg_type == libc::SCM_RIGHTS {
                let data = libc::CMSG_DATA(c) as *const libc::c_int;
                let count = ((*c).cmsg_len as usize - libc::CMSG_LEN(0) as usize)
                    / size_of::<libc::c_int>();
                for i in 0..count {
                    fds.push_back(OwnedFd::from_raw_fd(std::ptr::read_unaligned(data.add(i))));
                }
            }
            c = libc::CMSG_NXTHDR(&msg, c);
        }
    }
    if msg.msg_flags & libc::MSG_CTRUNC != 0 {
        return Err(bad("too many file descriptors"));
    }
    Ok(n)
}

/// Writes all of `bytes`, the file descriptors with its first byte.
pub fn send(fd: RawFd, bytes: &[u8], fds: &[OwnedFd]) -> io::Result<()> {
    let mut sent = 0;
    if !fds.is_empty() {
        let raw: Vec<libc::c_int> = fds.iter().map(|f| f.as_raw_fd()).collect();
        let len = raw.len() * size_of::<libc::c_int>();
        let space = unsafe { libc::CMSG_SPACE(len as u32) } as usize;
        let mut control = vec![0u64; space.div_ceil(8)];
        let mut iov = libc::iovec {
            iov_base: bytes.as_ptr() as *mut _,
            iov_len: bytes.len(),
        };
        // SAFETY: as in `recv`; one SCM_RIGHTS block sized for `raw`.
        let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = control.as_mut_ptr().cast();
        msg.msg_controllen = space as _;
        unsafe {
            let c = libc::CMSG_FIRSTHDR(&msg);
            (*c).cmsg_level = libc::SOL_SOCKET;
            (*c).cmsg_type = libc::SCM_RIGHTS;
            (*c).cmsg_len = libc::CMSG_LEN(len as u32) as _;
            std::ptr::copy_nonoverlapping(raw.as_ptr().cast::<u8>(), libc::CMSG_DATA(c), len);
        }
        sent = loop {
            let n = unsafe { libc::sendmsg(fd, &msg, libc::MSG_NOSIGNAL) };
            if n >= 0 {
                break n as usize;
            }
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e);
            }
        };
    }
    while sent < bytes.len() {
        let rest = &bytes[sent..];
        let n = unsafe { libc::send(fd, rest.as_ptr().cast(), rest.len(), libc::MSG_NOSIGNAL) };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e);
            }
            continue;
        }
        sent += n as usize;
    }
    Ok(())
}

/// Splits a stream into messages, each with its file descriptors.
pub struct Reader {
    stream: UnixStream,
    buf: Vec<u8>,
    fds: VecDeque<OwnedFd>,
}

impl Reader {
    pub fn new(stream: UnixStream) -> Reader {
        Reader {
            stream,
            buf: Vec::new(),
            fds: VecDeque::new(),
        }
    }

    pub fn stream(&self) -> &UnixStream {
        &self.stream
    }

    /// The next message; None when the other side has closed.
    pub fn next(&mut self) -> io::Result<Option<Message>> {
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            if let Some(len) = message_len(&self.buf)? {
                if self.buf.len() >= len {
                    let bytes: Vec<u8> = self.buf.drain(..len).collect();
                    let header = parse(&bytes)?;
                    let n = (header.unix_fds as usize).min(self.fds.len());
                    let fds = self.fds.drain(..n).collect();
                    return Ok(Some(Message { header, bytes, fds }));
                }
            }
            let n = recv(self.stream.as_raw_fd(), &mut chunk, &mut self.fds)?;
            if n == 0 {
                return Ok(None);
            }
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }
}

// ---- addresses and the handshake ----------------------------------------------------------------

fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The session bus's address, from `DBUS_SESSION_BUS_ADDRESS` or its usual place; None when
/// there is none or it is turned off (`disabled:`, as the tests run).
pub fn session_address() -> Option<String> {
    match std::env::var("DBUS_SESSION_BUS_ADDRESS") {
        Ok(a) if !a.is_empty() => (!a.starts_with("disabled:")).then_some(a),
        _ => {
            let p = std::path::PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?).join("bus");
            p.exists().then(|| format!("unix:path={}", p.display()))
        }
    }
}

/// Connects to the first `unix:` transport of an address (`path=` or `abstract=`).
pub fn connect(address: &str) -> io::Result<UnixStream> {
    let mut last = io::Error::new(io::ErrorKind::NotFound, "no unix transport in the address");
    for part in address.split(';') {
        let Some(rest) = part.strip_prefix("unix:") else {
            continue;
        };
        for kv in rest.split(',') {
            let r = if let Some(p) = kv.strip_prefix("path=") {
                UnixStream::connect(unescape(p))
            } else if let Some(a) = kv.strip_prefix("abstract=") {
                use std::os::linux::net::SocketAddrExt;
                std::os::unix::net::SocketAddr::from_abstract_name(unescape(a).as_bytes())
                    .and_then(|addr| UnixStream::connect_addr(&addr))
            } else {
                continue;
            };
            match r {
                Ok(s) => return Ok(s),
                Err(e) => last = e,
            }
        }
    }
    Err(last)
}

/// One handshake line, without its CRLF. Read a byte at a time: whatever follows BEGIN is a
/// message and stays in the socket.
fn read_line(s: &mut UnixStream) -> io::Result<String> {
    let mut line = Vec::new();
    let mut b = [0u8];
    while !line.ends_with(b"\r\n") {
        if s.read(&mut b)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        line.push(b[0]);
        if line.len() > 16 * 1024 {
            return Err(bad("handshake line too long"));
        }
    }
    line.truncate(line.len() - 2);
    String::from_utf8(line).map_err(|_| bad("handshake line is not UTF-8"))
}

fn uid_hex() -> String {
    let uid = unsafe { libc::getuid() };
    uid.to_string()
        .bytes()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Our side of the handshake with a bus: EXTERNAL as this user, file descriptors on. Returns the
/// bus's GUID.
pub fn client_auth(s: &mut UnixStream) -> io::Result<String> {
    s.write_all(format!("\0AUTH EXTERNAL {}\r\n", uid_hex()).as_bytes())?;
    let line = read_line(s)?;
    let guid = line
        .strip_prefix("OK ")
        .ok_or_else(|| bad(&format!("bus refused us: {line}")))?
        .to_string();
    s.write_all(b"NEGOTIATE_UNIX_FD\r\n")?;
    let line = read_line(s)?;
    if line != "AGREE_UNIX_FD" {
        return Err(bad(&format!("bus passes no file descriptors: {line}")));
    }
    s.write_all(b"BEGIN\r\n")?;
    Ok(guid)
}

/// The bus's side of the handshake with an app: EXTERNAL only (the caller has checked the peer is
/// this user), file descriptors if it asks. Commands may come all at once, as sd-bus sends them.
pub fn server_auth(s: &mut UnixStream, guid: &str) -> io::Result<()> {
    let mut nul = [0u8];
    s.read_exact(&mut nul)?;
    if nul[0] != 0 {
        return Err(bad("no credentials byte"));
    }
    let mut authed = false;
    let mut waiting = false;
    loop {
        let line = read_line(s)?;
        let (cmd, arg) = line.split_once(' ').unwrap_or((line.as_str(), ""));
        let reply = match cmd {
            "AUTH" if !authed => {
                let mut words = arg.split(' ');
                match (words.next(), words.next()) {
                    (Some("EXTERNAL"), Some(_)) => {
                        authed = true;
                        format!("OK {guid}")
                    }
                    (Some("EXTERNAL"), None) => {
                        waiting = true;
                        "DATA".into()
                    }
                    _ => "REJECTED EXTERNAL".into(),
                }
            }
            "DATA" if waiting => {
                waiting = false;
                authed = true;
                format!("OK {guid}")
            }
            "NEGOTIATE_UNIX_FD" if authed => "AGREE_UNIX_FD".into(),
            "BEGIN" if authed => return Ok(()),
            "CANCEL" | "ERROR" => {
                authed = false;
                waiting = false;
                "REJECTED EXTERNAL".into()
            }
            _ => "ERROR".into(),
        };
        s.write_all(format!("{reply}\r\n").as_bytes())?;
    }
}

// ---- a blocking client --------------------------------------------------------------------------

pub struct Conn {
    reader: Reader,
    serial: u32,
    /// Our unique name on the bus.
    pub name: String,
    queue: VecDeque<Message>,
}

impl Conn {
    pub fn open(address: &str, wait: Duration) -> io::Result<Conn> {
        let mut s = connect(address)?;
        s.set_read_timeout(Some(wait))?;
        client_auth(&mut s)?;
        let mut c = Conn {
            reader: Reader::new(s),
            serial: 0,
            name: String::new(),
            queue: VecDeque::new(),
        };
        let reply = c.call(BUS, BUS_PATH, BUS, "Hello", "", &[], wait)?;
        c.name = reply
            .strings(1)
            .and_then(|v| v.into_iter().next())
            .unwrap_or_default();
        Ok(c)
    }

    pub fn next_serial(&mut self) -> u32 {
        self.serial += 1;
        self.serial
    }

    pub fn send(&mut self, bytes: &[u8], fds: &[OwnedFd]) -> io::Result<()> {
        send(self.reader.stream().as_raw_fd(), bytes, fds)
    }

    /// Sends a method call; returns its serial.
    #[allow(clippy::too_many_arguments)]
    pub fn call_async(
        &mut self,
        dest: &str,
        path: &str,
        interface: &str,
        member: &str,
        signature: &str,
        body: &[u8],
        flags: u8,
    ) -> io::Result<u32> {
        let serial = self.next_serial();
        let msg = build(
            &Out {
                kind: METHOD_CALL,
                flags,
                serial,
                path: Some(path),
                interface: Some(interface),
                member: Some(member),
                destination: Some(dest),
                signature,
                ..Out::default()
            },
            body,
        );
        self.send(&msg, &[])?;
        Ok(serial)
    }

    /// Calls a method and waits up to `wait` for its reply (an error reply is an error).
    #[allow(clippy::too_many_arguments)]
    pub fn call(
        &mut self,
        dest: &str,
        path: &str,
        interface: &str,
        member: &str,
        signature: &str,
        body: &[u8],
        wait: Duration,
    ) -> io::Result<Message> {
        let serial = self.call_async(dest, path, interface, member, signature, body, 0)?;
        let m = self.reply_to(serial, wait)?;
        if m.header.kind == ERROR {
            let why = m
                .strings(1)
                .and_then(|v| v.into_iter().next())
                .unwrap_or_default();
            return Err(io::Error::other(format!(
                "{}: {why}",
                m.header.error_name.as_deref().unwrap_or("error")
            )));
        }
        Ok(m)
    }

    /// Waits up to `wait` for the reply to `serial`; other messages wait in the queue.
    pub fn reply_to(&mut self, serial: u32, wait: Duration) -> io::Result<Message> {
        let end = Instant::now() + wait;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            self.reader.stream().set_read_timeout(Some(left))?;
            // A read timeout comes back as EAGAIN (WouldBlock); a partial message stays buffered.
            let m = match self.reader.next() {
                Ok(Some(m)) => m,
                Ok(None) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                Err(e) => return Err(e),
            };
            if matches!(m.header.kind, METHOD_RETURN | ERROR)
                && m.header.reply_serial == Some(serial)
            {
                return Ok(m);
            }
            self.queue.push_back(m);
        }
    }

    /// The next message (queued ones first), waiting as long as it takes; None once the bus has
    /// gone.
    pub fn next(&mut self) -> io::Result<Option<Message>> {
        if let Some(m) = self.queue.pop_front() {
            return Ok(Some(m));
        }
        self.reader.stream().set_read_timeout(None)?;
        self.reader.next()
    }

    /// Asks the bus to send us messages that match `rule`, without waiting for its answer.
    pub fn add_match(&mut self, rule: &str) -> io::Result<()> {
        self.call_async(
            BUS,
            BUS_PATH,
            BUS,
            "AddMatch",
            "s",
            &strings(&[rule]),
            NO_REPLY_EXPECTED,
        )
        .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_and_reads_a_message() {
        let mut body = Wr::default();
        body.string("org.freedesktop.appearance");
        body.string("color-scheme");
        body.variant(&Value::U32(2));
        let bytes = build(
            &Out {
                kind: SIGNAL,
                serial: 7,
                path: Some("/org/freedesktop/portal/desktop"),
                interface: Some("org.freedesktop.portal.Settings"),
                member: Some("SettingChanged"),
                sender: Some(":1.5"),
                signature: "ssv",
                ..Out::default()
            },
            &body.b,
        );
        assert_eq!(message_len(&bytes).unwrap(), Some(bytes.len()));
        assert_eq!(message_len(&bytes[..15]).unwrap(), None);
        let h = parse(&bytes).unwrap();
        assert_eq!(h.kind, SIGNAL);
        assert_eq!(h.serial, 7);
        assert!(h.is("org.freedesktop.portal.Settings", "SettingChanged"));
        assert_eq!(h.sender.as_deref(), Some(":1.5"));
        assert_eq!(h.signature, "ssv");
        let m = Message {
            header: h,
            bytes,
            fds: vec![],
        };
        assert_eq!(
            m.strings(2).unwrap(),
            vec!["org.freedesktop.appearance", "color-scheme"]
        );
        let mut r = m.body();
        r.skip("s").unwrap();
        r.skip("s").unwrap();
        assert_eq!(r.signature().unwrap(), "u");
        assert_eq!(r.u32().unwrap(), 2);
    }

    #[test]
    fn reads_big_endian_messages() {
        // A method call from a big-endian peer: serial 3, member "Hi", body "s" = "x".
        let mut b = vec![b'B', METHOD_CALL, 0, 1];
        b.extend(8u32.to_be_bytes()); // body: u32 len + "x\0" + pad... = 6, padded below
        b.extend(3u32.to_be_bytes());
        let mut fields = Vec::new();
        fields.extend([F_MEMBER, 1, b's', 0]);
        fields.extend(2u32.to_be_bytes());
        fields.extend(b"Hi\0");
        fields.extend([0u8; 5]); // to 8
        fields.extend([F_SIGNATURE, 1, b'g', 0, 1, b's', 0]);
        b.extend((fields.len() as u32).to_be_bytes());
        b.extend(&fields);
        while b.len() % 8 != 0 {
            b.push(0);
        }
        let body_at = b.len();
        b.extend(1u32.to_be_bytes());
        b.extend(b"x\0");
        b.extend([0u8; 2]);
        assert_eq!(b.len() - body_at, 8);
        let h = parse(&b).unwrap();
        assert!(h.big_endian);
        assert_eq!(h.serial, 3);
        assert_eq!(h.member.as_deref(), Some("Hi"));
        let m = Message {
            header: h,
            bytes: b,
            fds: vec![],
        };
        assert_eq!(m.strings(1).unwrap(), vec!["x"]);
    }

    #[test]
    fn copies_nested_values_by_signature() {
        // a{sa{sv}} with a struct, an array of strings and a double among the values.
        let mut w = Wr::default();
        let outer = w.array_start("{sa{sv}}");
        w.pad(8);
        w.string("ns");
        let inner = w.array_start("{sv}");
        for (k, sig) in [("a", "(ddd)"), ("b", "as"), ("c", "u")] {
            w.pad(8);
            w.string(k);
            w.signature(sig);
            match sig {
                "(ddd)" => {
                    w.pad(8);
                    for v in [0.1f64, 0.2, 0.3] {
                        w.pad(8);
                        w.b.extend(v.to_bits().to_le_bytes());
                    }
                }
                "as" => {
                    let at = w.array_start("s");
                    w.string("x");
                    w.string("yz");
                    w.array_end(at);
                }
                _ => w.u32(9),
            }
        }
        w.array_end(inner);
        w.array_end(outer);
        let msg = build(
            &Out {
                kind: METHOD_RETURN,
                serial: 1,
                reply_serial: Some(4),
                signature: "a{sa{sv}}",
                ..Out::default()
            },
            &w.b,
        );
        let m = Message {
            header: parse(&msg).unwrap(),
            bytes: msg,
            fds: vec![],
        };
        let mut r = m.body();
        let mut copy = Wr::default();
        r.copy("a{sa{sv}}", Some(&mut copy)).unwrap();
        assert_eq!(copy.b, w.b);
        assert_eq!(r.pos, m.bytes.len());
        assert_eq!(
            types("a{sv}u(ii)as").unwrap(),
            vec!["a{sv}", "u", "(ii)", "as"]
        );
        assert!(types("a{sv").is_err());
    }

    #[test]
    fn rejects_garbage() {
        assert!(message_len(b"Xxxxxxxxxxxxxxxxxxxx").is_err());
        let mut huge = vec![b'l', 1, 0, 1];
        huge.extend(u32::MAX.to_le_bytes());
        huge.extend([0u8; 8]);
        assert!(message_len(&huge).is_err());
        let mut r = Rd {
            b: &[255, 0, 0, 0],
            pos: 0,
            big: false,
            depth: 0,
        };
        assert!(r.string().is_err());
    }

    #[test]
    fn rejects_broken_signatures_without_panicking() {
        // An unknown header field is skipped by the signature on the wire, whatever it says.
        for sig in ["a", "(", "()", "a()", "(u", "{s"] {
            let mut fields = vec![200u8, sig.len() as u8];
            fields.extend(sig.as_bytes());
            fields.push(0);
            while fields.len() % 4 != 0 {
                fields.push(0);
            }
            fields.extend([0u8; 4]);
            let mut msg = vec![b'l', METHOD_CALL, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0];
            msg.extend((fields.len() as u32).to_le_bytes());
            msg.extend(&fields);
            while msg.len() % 8 != 0 {
                msg.push(0);
            }
            assert!(parse(&msg).is_err(), "{sig:?} accepted");
        }
        // A value of an empty struct, which would never move the reader on.
        let mut w = Wr::default();
        w.u32(4);
        w.pad(8);
        let mut r = Rd {
            b: &w.b,
            pos: 0,
            big: false,
            depth: 0,
        };
        assert!(r.skip("a()").is_err());
    }

    #[test]
    fn plays_both_sides_of_the_handshake() {
        // sd-bus sends every command at once, BEGIN and the first message right behind.
        let (mut app, mut bus) = UnixStream::pair().unwrap();
        let t = std::thread::spawn(move || {
            server_auth(&mut bus, "0123456789abcdef0123456789abcdef").unwrap();
            let mut rest = [0u8; 4];
            bus.read_exact(&mut rest).unwrap();
            rest
        });
        app.write_all(b"\0AUTH EXTERNAL 31303030\r\nNEGOTIATE_UNIX_FD\r\nBEGIN\r\nl\x01\x00\x01")
            .unwrap();
        assert_eq!(t.join().unwrap(), *b"l\x01\x00\x01");
        let mut answers = String::new();
        app.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let mut buf = [0u8; 256];
        let n = app.read(&mut buf).unwrap();
        answers.push_str(std::str::from_utf8(&buf[..n]).unwrap());
        assert_eq!(
            answers,
            "OK 0123456789abcdef0123456789abcdef\r\nAGREE_UNIX_FD\r\n"
        );

        // EXTERNAL without its data first; anything else is turned away.
        let (mut app, mut bus) = UnixStream::pair().unwrap();
        let t = std::thread::spawn(move || server_auth(&mut bus, "g").is_ok());
        app.write_all(b"\0AUTH ANONYMOUS\r\nAUTH EXTERNAL\r\nDATA\r\nBEGIN\r\n")
            .unwrap();
        assert!(t.join().unwrap());
        let n = app.read(&mut buf).unwrap();
        assert_eq!(
            std::str::from_utf8(&buf[..n]).unwrap(),
            "REJECTED EXTERNAL\r\nDATA\r\nOK g\r\n"
        );

        // The client side against the server side.
        let (mut app, mut bus) = UnixStream::pair().unwrap();
        let t = std::thread::spawn(move || server_auth(&mut bus, "guid").is_ok());
        assert_eq!(client_auth(&mut app).unwrap(), "guid");
        assert!(t.join().unwrap());
    }

    #[test]
    fn passes_file_descriptors() {
        let (a, b) = UnixStream::pair().unwrap();
        let (r, mut w) = std::io::pipe().unwrap();
        let fd: OwnedFd = r.into();
        let msg = build(
            &Out {
                kind: METHOD_RETURN,
                serial: 1,
                reply_serial: Some(1),
                signature: "h",
                unix_fds: 1,
                ..Out::default()
            },
            &0u32.to_le_bytes(),
        );
        send(a.as_raw_fd(), &msg, &[fd]).unwrap();
        let mut reader = Reader::new(b);
        let m = reader.next().unwrap().unwrap();
        assert_eq!(m.fds.len(), 1);
        w.write_all(b"through").unwrap();
        drop(w);
        let mut got = String::new();
        std::fs::File::from(m.fds.into_iter().next().unwrap())
            .read_to_string(&mut got)
            .unwrap();
        assert_eq!(got, "through");
    }

    #[test]
    fn reads_bus_addresses() {
        assert_eq!(unescape("/run/user/1000/a%2cb"), "/run/user/1000/a,b");
        assert_eq!(unescape("100%"), "100%");
        let dir = crate::testutil::tempdir("dbus-addr");
        let path = dir.join("s");
        let _l = std::os::unix::net::UnixListener::bind(&path).unwrap();
        assert!(connect(&format!("tcp:host=x;unix:path={}", path.display())).is_ok());
        assert!(connect("tcp:host=x").is_err());
    }
}
