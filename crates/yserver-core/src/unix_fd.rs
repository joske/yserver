//! Unix-socket helpers for receiving file descriptors via `SCM_RIGHTS`.
//!
//! MIT-SHM `AttachFd` (extension v1.2) passes a shared-memory file
//! descriptor in the cmsg of the same message that delivers the request
//! body. `std::os::unix::net::UnixStream::read` skips the cmsg, so we wrap
//! `recvmsg(2)` directly.

use std::{
    collections::VecDeque,
    io,
    mem::MaybeUninit,
    net::TcpStream,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::net::UnixStream,
    },
};

use crate::transport::Transport;

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
const RECV_FLAGS: libc::c_int = libc::MSG_CMSG_CLOEXEC;
#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
const RECV_FLAGS: libc::c_int = 0;
/// Without `MSG_CMSG_CLOEXEC` each received fd gets `FD_CLOEXEC` after the
/// fact; the window is harmless because the server never execs while reading.
const RECV_SETS_CLOEXEC: bool = RECV_FLAGS != 0;

fn set_cloexec(fd: libc::c_int) {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags >= 0 {
        unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) };
    }
}

/// Most descriptors accepted in one message, as Xorg's `MAX_FDS`
/// (`Xtranssock.c`), and most a connection may leave waiting for a request.
/// Xorg has no such second bound; without it one client could use up the
/// server's descriptors.
const MAX_FDS: usize = 128;

/// Control buffer space for [`MAX_FDS`] descriptors.
const CONTROL_LEN: usize =
    unsafe { libc::CMSG_SPACE((MAX_FDS * std::mem::size_of::<libc::c_int>()) as u32) } as usize;

/// Read up to `buf.len()` bytes from `stream` and collect any file
/// descriptors that arrived via `SCM_RIGHTS` in the same message. Returns
/// `(bytes_read, fds)`; each `OwnedFd` closes automatically when dropped.
pub fn recv_with_fds(stream: &mut UnixStream, buf: &mut [u8]) -> io::Result<(usize, Vec<OwnedFd>)> {
    // `u64`s, for the alignment of `cmsghdr`.
    let mut cmsg_buf = [0u64; CONTROL_LEN.div_ceil(std::mem::size_of::<u64>())];
    let mut iov = libc::iovec {
        iov_base: buf.as_mut_ptr().cast(),
        iov_len: buf.len(),
    };
    let mut msg: libc::msghdr = unsafe { MaybeUninit::zeroed().assume_init() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cmsg_buf.as_mut_ptr().cast();
    msg.msg_controllen = CONTROL_LEN as _;

    let n = unsafe { libc::recvmsg(stream.as_raw_fd(), &mut msg, RECV_FLAGS) };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }

    let mut fds = Vec::new();
    let mut cmsg = unsafe { libc::CMSG_FIRSTHDR(&msg) };
    while !cmsg.is_null() {
        let header = unsafe { &*cmsg };
        if header.cmsg_level == libc::SOL_SOCKET && header.cmsg_type == libc::SCM_RIGHTS {
            let data = unsafe { libc::CMSG_DATA(cmsg) };
            // The cmsg payload is `cmsg_len - CMSG_LEN(0)` bytes wide, holding
            // packed `int` fds. Use CMSG_LEN(0) to find the header size in a
            // portable way (some libc implementations pad after the header).
            let header_len = unsafe { libc::CMSG_LEN(0) } as usize;
            // A truncated message can keep its full `cmsg_len` on the BSDs and
            // macOS, so stop where the kernel stopped writing too.
            // `usize` on Linux, `u32` on the others.
            #[allow(clippy::unnecessary_cast)]
            let written = (msg.msg_controllen as usize).min(CONTROL_LEN);
            let room = (msg.msg_control as usize + written).saturating_sub(data as usize);
            let payload_len = (header.cmsg_len as usize)
                .saturating_sub(header_len)
                .min(room);
            let count = payload_len / std::mem::size_of::<libc::c_int>();
            for i in 0..count {
                let mut fd: libc::c_int = -1;
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        data.add(i * std::mem::size_of::<libc::c_int>()),
                        (&raw mut fd).cast(),
                        std::mem::size_of::<libc::c_int>(),
                    );
                }
                if !RECV_SETS_CLOEXEC {
                    set_cloexec(fd);
                }
                // SAFETY: recvmsg(2) installed this descriptor for us; owning it
                // immediately ensures an error return (e.g. MSG_CTRUNC) closes it.
                fds.push(unsafe { OwnedFd::from_raw_fd(fd) });
            }
        }
        cmsg = unsafe { libc::CMSG_NXTHDR(&msg, cmsg) };
    }

    if msg.msg_flags & libc::MSG_CTRUNC != 0 {
        return Err(io::Error::other("recvmsg: cmsg truncated"));
    }

    Ok((n as usize, fds))
}

/// One `sendmsg(2)` of `bytes` over `stream` with `fd` in its `SCM_RIGHTS`,
/// which the receiving end gets with the first byte: the bytes it took. The
/// rest is the caller's to send without the descriptor
/// (`client_io::drain_outbound`).
pub fn send_with_fd(stream: &mut UnixStream, bytes: &[u8], fd: RawFd) -> io::Result<usize> {
    let mut iov = libc::iovec {
        iov_base: bytes.as_ptr() as *mut _,
        iov_len: bytes.len(),
    };
    // msg_controllen must be exactly CMSG_SPACE(sizeof(int)): 24 on Linux
    // x86_64, 16 on macOS, which rejects a longer control buffer (EINVAL).
    let mut cmsg_buf = [0u64; 4];
    let control_len = unsafe { libc::CMSG_SPACE(std::mem::size_of::<libc::c_int>() as u32) };
    let mut msg: libc::msghdr = unsafe { MaybeUninit::zeroed().assume_init() };
    msg.msg_iov = &raw mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cmsg_buf.as_mut_ptr().cast();
    msg.msg_controllen = control_len as _;
    unsafe {
        let cmsg = libc::CMSG_FIRSTHDR(&raw const msg);
        (*cmsg).cmsg_level = libc::SOL_SOCKET;
        (*cmsg).cmsg_type = libc::SCM_RIGHTS;
        (*cmsg).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<libc::c_int>() as u32) as _;
        std::ptr::copy_nonoverlapping(
            (&raw const fd).cast(),
            libc::CMSG_DATA(cmsg),
            std::mem::size_of::<libc::c_int>(),
        );
        let n = libc::sendmsg(stream.as_raw_fd(), &raw const msg, 0);
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(n as usize)
    }
}

/// `Read` adapter over a `UnixStream` that uses `recvmsg(2)` under the hood
/// so any file descriptors that arrive via `SCM_RIGHTS` are queued for
/// later retrieval. The X11 dispatcher uses this to pull the FD that
/// accompanies a `MIT-SHM AttachFd` request.
pub(crate) struct UnixFdReader {
    stream: UnixStream,
    /// Bytes received but not yet handed out via `Read`.
    buf: Vec<u8>,
    /// Read cursor into `buf`.
    pos: usize,
    /// FDs received in cmsgs, in arrival order.
    fds: VecDeque<OwnedFd>,
}

impl UnixFdReader {
    fn new(stream: UnixStream) -> Self {
        Self {
            stream,
            buf: Vec::with_capacity(4096),
            pos: 0,
            fds: VecDeque::new(),
        }
    }

    /// Pop the next received FD, if any.
    fn pop_fd(&mut self) -> Option<OwnedFd> {
        self.fds.pop_front()
    }

    fn fill(&mut self) -> io::Result<()> {
        debug_assert!(
            self.pos == self.buf.len(),
            "UnixFdReader::fill called with bytes still buffered",
        );
        self.buf.clear();
        self.buf.resize(4096, 0);
        match recv_with_fds(&mut self.stream, &mut self.buf) {
            Ok((n, fds)) => {
                if n == 0 && fds.is_empty() {
                    // Peer closed the connection.
                    self.buf.clear();
                    self.pos = 0;
                    return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
                }
                if self.fds.len().saturating_add(fds.len()) > MAX_FDS {
                    self.buf.clear();
                    self.pos = 0;
                    return Err(io::Error::other("recvmsg: too many queued fds"));
                }
                self.buf.truncate(n);
                self.pos = 0;
                self.fds.extend(fds);
                Ok(())
            }
            Err(e) => {
                // Restore the empty-buffer invariant so a caller that
                // retries (e.g. after `WouldBlock` + poll) sees a
                // clean state. Without this, `pos == buf.len` (the
                // debug assert at the top) would fail because we
                // already resized buf to 4096.
                self.buf.clear();
                self.pos = 0;
                Err(e)
            }
        }
    }
}

impl io::Read for UnixFdReader {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        if self.pos == self.buf.len() {
            self.fill()?;
        }
        let avail = self.buf.len() - self.pos;
        let n = avail.min(dst.len());
        dst[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

/// Reader for client ingress. Unix connections retain their `SCM_RIGHTS`
/// receive queue; TCP connections are ordinary byte streams and therefore
/// cannot hold received file descriptors.
pub(crate) enum FdReader {
    Unix(UnixFdReader),
    Tcp(TcpStream),
}

impl FdReader {
    pub fn new(stream: Transport) -> Self {
        match stream {
            Transport::Unix(stream) => Self::Unix(UnixFdReader::new(stream)),
            Transport::Tcp(stream) => Self::Tcp(stream),
            #[cfg(test)]
            Transport::Capture(_) => panic!("test capture transport cannot read client requests"),
        }
    }

    /// Pop the next descriptor received on a Unix connection. TCP has no
    /// descriptor-passing mechanism and always returns `None`.
    pub fn pop_fd(&mut self) -> Option<OwnedFd> {
        match self {
            Self::Unix(reader) => reader.pop_fd(),
            Self::Tcp(_) => None,
        }
    }

    /// Raw fd backing this reader. Useful for `poll(2)` waits in the
    /// reader-thread WouldBlock retry loop.
    pub fn fd(&self) -> RawFd {
        match self {
            Self::Unix(reader) => reader.stream.as_raw_fd(),
            Self::Tcp(stream) => stream.as_raw_fd(),
        }
    }
}

impl io::Read for FdReader {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Unix(reader) => reader.read(dst),
            Self::Tcp(stream) => stream.read(dst),
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    use super::MAX_FDS;
    use super::{FdReader, recv_with_fds, send_with_fd, set_cloexec};
    use crate::transport::Transport;
    use std::{
        io::Write,
        net::{TcpListener, TcpStream},
        os::{fd::AsRawFd, unix::net::UnixStream},
    };

    fn tcp_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback TCP listener");
        let address = listener.local_addr().expect("loopback listener address");
        let client = TcpStream::connect(address).expect("connect loopback TCP client");
        let (server, _) = listener.accept().expect("accept loopback TCP client");
        (server, client)
    }

    #[test]
    fn round_trips_a_file_descriptor_through_a_unix_socket() {
        // Set up a connected pair of unix sockets.
        let (mut tx, mut rx) = UnixStream::pair().expect("socketpair");

        // Create a real file fd we can identify by content. /tmp/yserver-fd-test
        // is fine even on a read-only $HOME because /tmp is tmpfs.
        let path = format!("/tmp/yserver-fd-test-{}", std::process::id());
        {
            let mut f = std::fs::File::create(&path).expect("create temp");
            f.write_all(b"hello-from-fd").expect("write probe");
        }
        let f = std::fs::File::open(&path).expect("reopen for fd");
        let raw = f.as_raw_fd();

        send_with_fd(&mut tx, b"PAYLOAD", raw).expect("sendmsg");

        let mut buf = [0u8; 32];
        let (n, fds) = recv_with_fds(&mut rx, &mut buf).expect("recvmsg");
        assert_eq!(&buf[..n], b"PAYLOAD");
        assert_eq!(fds.len(), 1, "exactly one fd received");

        // Read through the *received* fd: contents must match what we wrote.
        use std::io::Read;
        let mut received = std::fs::File::from(fds.into_iter().next().unwrap());
        let mut got = String::new();
        received
            .read_to_string(&mut got)
            .expect("read via received fd");
        assert_eq!(got, "hello-from-fd");

        let _ = std::fs::remove_file(&path);
    }

    fn is_cloexec(fd: i32) -> bool {
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        flags & libc::FD_CLOEXEC != 0
    }

    #[test]
    fn received_fds_are_close_on_exec() {
        let (mut tx, mut rx) = UnixStream::pair().expect("socketpair");
        let (probe, _keep) = UnixStream::pair().expect("probe socketpair");
        send_with_fd(&mut tx, b"x", probe.as_raw_fd()).expect("sendmsg");
        let mut buf = [0u8; 4];
        let (_, fds) = recv_with_fds(&mut rx, &mut buf).expect("recvmsg");
        assert_eq!(fds.len(), 1);
        assert!(
            is_cloexec(fds[0].as_raw_fd()),
            "received fd must be FD_CLOEXEC"
        );
    }

    #[test]
    fn set_cloexec_marks_an_inherited_fd() {
        let (sock, _peer) = UnixStream::pair().expect("socketpair");
        // dup() never copies FD_CLOEXEC.
        let fd = unsafe { libc::dup(sock.as_raw_fd()) };
        assert!(fd >= 0 && !is_cloexec(fd));
        set_cloexec(fd);
        assert!(is_cloexec(fd));
        unsafe { libc::close(fd) };
    }

    #[test]
    fn returns_no_fds_when_sender_did_not_attach_one() {
        let (mut tx, mut rx) = UnixStream::pair().expect("socketpair");
        tx.write_all(b"plain bytes").expect("write");
        let mut buf = [0u8; 32];
        let (n, fds) = recv_with_fds(&mut rx, &mut buf).expect("recvmsg");
        assert_eq!(&buf[..n], b"plain bytes");
        assert!(fds.is_empty(), "no fds in cmsg");
    }

    #[test]
    fn fd_reader_yields_bytes_via_read_and_makes_fds_available() {
        use std::io::Read;

        let (mut tx, rx) = UnixStream::pair().expect("socketpair");

        let path = format!("/tmp/yserver-fd-reader-test-{}", std::process::id());
        {
            let mut f = std::fs::File::create(&path).expect("create");
            f.write_all(b"ok").expect("write");
        }
        let f = std::fs::File::open(&path).expect("reopen");
        send_with_fd(&mut tx, b"helloworld", f.as_raw_fd()).expect("send");
        // Send one more chunk without an fd, to verify the reader buffers
        // properly across multiple recvmsg calls.
        tx.write_all(b"trailing").expect("write");
        drop(tx);

        let mut reader = FdReader::new(Transport::Unix(rx));
        let mut buf = [0u8; 5];
        reader.read_exact(&mut buf).expect("first chunk");
        assert_eq!(&buf, b"hello");
        let mut buf = [0u8; 5];
        reader.read_exact(&mut buf).expect("rest of first message");
        assert_eq!(&buf, b"world");

        // The FD that came with the first message must be drainable now.
        let fd = reader.pop_fd().expect("fd from queue");
        assert!(reader.pop_fd().is_none(), "queue empty after one fd");

        // Second message should still be readable, no fd attached.
        let mut buf = [0u8; 8];
        reader.read_exact(&mut buf).expect("second chunk");
        assert_eq!(&buf, b"trailing");

        // Verify the FD points at the file we sent.
        let mut received = std::fs::File::from(fd);
        let mut got = String::new();
        received.read_to_string(&mut got).expect("read fd");
        assert_eq!(got, "ok");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn fd_reader_reads_tcp_bytes_without_file_descriptors() {
        use std::io::Read;

        let (server, mut client) = tcp_pair();
        client.write_all(b"tcp payload").expect("write TCP payload");

        let mut reader = FdReader::new(Transport::Tcp(server));
        assert!(
            matches!(reader, FdReader::Tcp(_)),
            "TCP has its own reader variant"
        );

        let mut bytes = [0; 11];
        reader.read_exact(&mut bytes).expect("read TCP payload");
        assert_eq!(&bytes, b"tcp payload");
        assert!(
            reader.pop_fd().is_none(),
            "TCP cannot receive SCM_RIGHTS fds"
        );
    }

    /// The tests of the limits run on Linux only: how many descriptors one
    /// message or one process may hold differs per kernel.
    #[cfg(target_os = "linux")]
    fn send_fds(stream: &mut UnixStream, bytes: &[u8], fds: &[libc::c_int]) {
        let data_len = std::mem::size_of_val(fds);
        let control_len = unsafe { libc::CMSG_SPACE(data_len as u32) } as usize;
        let mut cmsg_buf = vec![0u64; control_len.div_ceil(std::mem::size_of::<u64>())];
        let mut iov = libc::iovec {
            iov_base: bytes.as_ptr().cast_mut().cast(),
            iov_len: bytes.len(),
        };
        let mut msg: libc::msghdr = unsafe { std::mem::MaybeUninit::zeroed().assume_init() };
        msg.msg_iov = &raw mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = cmsg_buf.as_mut_ptr().cast();
        msg.msg_controllen = control_len as _;
        unsafe {
            let cmsg = libc::CMSG_FIRSTHDR(&raw const msg);
            (*cmsg).cmsg_level = libc::SOL_SOCKET;
            (*cmsg).cmsg_type = libc::SCM_RIGHTS;
            (*cmsg).cmsg_len = libc::CMSG_LEN(data_len as u32) as _;
            std::ptr::copy_nonoverlapping(fds.as_ptr().cast(), libc::CMSG_DATA(cmsg), data_len);
            let n = libc::sendmsg(stream.as_raw_fd(), &raw const msg, 0);
            assert!(
                n == bytes.len() as isize,
                "sendmsg failed: {}",
                std::io::Error::last_os_error()
            );
        }
    }

    fn read_timed_pair() -> (UnixStream, UnixStream) {
        let (tx, rx) = UnixStream::pair().expect("socketpair");
        rx.set_read_timeout(Some(std::time::Duration::from_millis(200)))
            .expect("set_read_timeout");
        (tx, rx)
    }

    fn assert_peer_eof(peer: &mut UnixStream) {
        peer.set_read_timeout(Some(std::time::Duration::from_millis(200)))
            .expect("set_read_timeout");
        let mut byte = [0u8; 1];
        assert_eq!(
            std::io::Read::read(peer, &mut byte).expect("peer read should return EOF"),
            0
        );
    }

    #[test]
    fn dropping_reader_closes_queued_fds() {
        use std::io::Read;
        let (mut tx, rx) = read_timed_pair();
        let (probe, mut peer) = UnixStream::pair().expect("probe socketpair");
        send_with_fd(&mut tx, b"x", probe.as_raw_fd()).expect("send");
        drop(probe);
        let mut reader = FdReader::new(Transport::Unix(rx));
        reader.read_exact(&mut [0u8; 1]).expect("queue fd");
        drop(reader);
        assert_peer_eof(&mut peer);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn truncated_cmsg_errors_and_closes_fds() {
        let (mut tx, mut rx) = read_timed_pair();
        let (probe, mut peer) = UnixStream::pair().expect("probe socketpair");
        send_fds(&mut tx, b"x", &vec![probe.as_raw_fd(); MAX_FDS + 1]);
        drop(probe);
        let mut buf = [0u8; 4];
        assert!(recv_with_fds(&mut rx, &mut buf).is_err());
        assert_peer_eof(&mut peer);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn full_cmsg_receives_max_fds() {
        let (mut tx, mut rx) = read_timed_pair();
        let (probe, _peer) = UnixStream::pair().expect("probe socketpair");
        send_fds(&mut tx, b"x", &vec![probe.as_raw_fd(); MAX_FDS]);
        let mut buf = [0u8; 4];
        let (_, fds) = recv_with_fds(&mut rx, &mut buf).expect("recv full cmsg");
        assert_eq!(fds.len(), MAX_FDS);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn fd_reader_errors_when_queue_exceeds_max_fds() {
        use std::io::Read;
        let (mut tx, rx) = read_timed_pair();
        let (probe, mut peer) = UnixStream::pair().expect("probe socketpair");
        let half = vec![probe.as_raw_fd(); MAX_FDS / 2];
        send_fds(&mut tx, b"x", &half);
        send_fds(&mut tx, b"x", &half);
        send_fds(&mut tx, b"x", &half[..1]);
        drop(probe);
        let mut reader = FdReader::new(Transport::Unix(rx));
        reader.read_exact(&mut [0u8; 2]).expect("at the bound");
        assert!(reader.read_exact(&mut [0u8; 1]).is_err());
        drop(reader);
        assert_peer_eof(&mut peer);
    }
}
