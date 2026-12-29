//! MIT-SHM segment mappings, owned by `ServerState::shm_segments`.

#[cfg(any(unix, test))]
use crate::peer::PeerCred;
use yserver_protocol::x11::ClientId;

#[cfg(any(unix, test))]
#[derive(Clone, Copy, Debug)]
struct ShmPerm {
    uid: u32,
    gid: u32,
    cuid: u32,
    cgid: u32,
    mode: u32,
}

/// Whether a client with `cred` may attach a SysV segment whose `shm_perm`
/// is `perm`: Xorg's `shm_access` (`Xext/shm.c:310-370`), using the Unix
/// peer's effective uid and primary gid only. No fall-through from owner
/// to group or from group to others.
#[cfg(any(unix, test))]
fn shm_access_allowed(perm: &ShmPerm, cred: Option<PeerCred>, read_only: bool) -> bool {
    let shift = if let Some(cred) = cred {
        if cred.uid == 0 {
            return true;
        }
        if perm.uid == cred.uid || perm.cuid == cred.uid {
            6
        } else if perm.gid == cred.gid || perm.cgid == cred.gid {
            3
        } else {
            0
        }
    } else {
        0
    };
    let needed = if read_only { 0o4 } else { 0o6 } << shift;
    (perm.mode & needed) == needed
}

/// Why `MitShmSegment::from_shmid` refused a SysV segment.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShmAttachError {
    /// `shmat`, `shmctl(IPC_STAT)`, or the peer permission check failed.
    Access,
    /// The segment exists and is permitted, but has zero length.
    ZeroSize,
}

/// `<sys/shm.h>`'s `SHM_RDONLY`, which the libc crate omits for OpenBSD.
#[cfg(target_os = "openbsd")]
const SHM_RDONLY: libc::c_int = 0o10000;
#[cfg(all(unix, not(target_os = "openbsd")))]
const SHM_RDONLY: libc::c_int = libc::SHM_RDONLY;

/// A shared memory segment attached via MIT-SHM. Owns the lifetime of both
/// the file descriptor and the kernel mapping; the `Drop` impl `munmap`s
/// and closes the fd in the right order.
#[derive(Debug)]
pub struct MitShmSegment {
    pub owner: ClientId,
    /// Length of the memory mapping, in bytes.
    pub size: usize,
    /// Whether the client requested a read-only attach. We honour this on
    /// `GetImage` (which writes back into the segment) by failing those
    /// requests with `BadAccess`.
    pub read_only: bool,
    /// Pointer to the start of the mapping. Always non-null while this
    /// `MitShmSegment` is alive.
    addr: *mut libc::c_void,
    /// Backing source — either an FD we close on Drop, or a SysV shmat
    /// mapping we shmdt on Drop.
    #[cfg(unix)]
    backing: MitShmBacking,
}

#[cfg(unix)]
#[derive(Debug)]
enum MitShmBacking {
    /// `AttachFd`: file descriptor that backs `addr` via `mmap`.
    Fd(libc::c_int),
    /// Legacy `Attach`: SysV mapping. `addr` was returned by `shmat(2)`.
    Sysv,
}

// Safe to send across threads: the underlying memory is independent of any
// thread-local state, and we serialize access via `&mut ServerState`.
unsafe impl Send for MitShmSegment {}
unsafe impl Sync for MitShmSegment {}

/// Windows has no MIT-SHM, so no segment is ever made there.
#[cfg(unix)]
impl MitShmSegment {
    /// Map an attached file descriptor. Caller must have verified the FD
    /// references a regular file or memfd; we `fstat` to learn the size.
    ///
    /// On success, takes ownership of `fd` and will close it on `Drop`.
    pub fn from_fd(owner: ClientId, fd: libc::c_int, read_only: bool) -> std::io::Result<Self> {
        // Stat to get size.
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        let rc = unsafe { libc::fstat(fd, &mut stat) };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            unsafe { libc::close(fd) };
            return Err(err);
        }
        if stat.st_size <= 0 {
            unsafe { libc::close(fd) };
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "MIT-SHM AttachFd: zero-length segment",
            ));
        }
        let size = stat.st_size as usize;
        let prot = if read_only {
            libc::PROT_READ
        } else {
            libc::PROT_READ | libc::PROT_WRITE
        };
        let addr = unsafe { libc::mmap(std::ptr::null_mut(), size, prot, libc::MAP_SHARED, fd, 0) };
        if addr == libc::MAP_FAILED {
            let err = std::io::Error::last_os_error();
            unsafe { libc::close(fd) };
            return Err(err);
        }
        Ok(Self {
            owner,
            size,
            read_only,
            addr,
            backing: MitShmBacking::Fd(fd),
        })
    }

    /// Attach a SysV shared-memory segment created by the client via
    /// `shmget(2)`. Checks the segment's permissions against `cred` after
    /// attaching (Xorg `ProcShmAttach`, `Xext/shm.c:398-425`), detaching on
    /// refusal so no ID swap can race the check.
    pub fn from_shmid(
        owner: ClientId,
        shmid: u32,
        read_only: bool,
        cred: Option<PeerCred>,
    ) -> Result<Self, ShmAttachError> {
        let flags = if read_only { SHM_RDONLY } else { 0 };
        // SAFETY: shmat is fine to call with arbitrary user-provided shmid;
        // it returns (void*)-1 on failure.
        let addr = unsafe { libc::shmat(shmid as libc::c_int, std::ptr::null(), flags) };
        if addr == (-1_isize as *mut libc::c_void) {
            return Err(ShmAttachError::Access);
        }
        // Query the segment permissions and size via shmctl(IPC_STAT).
        let mut info: libc::shmid_ds = unsafe { std::mem::zeroed() };
        let rc = unsafe { libc::shmctl(shmid as libc::c_int, libc::IPC_STAT, &raw mut info) };
        if rc < 0 {
            unsafe { libc::shmdt(addr) };
            return Err(ShmAttachError::Access);
        }
        // `mode` is `u16` on Linux glibc/FreeBSD/macOS and `u32` on musl/OpenBSD.
        #[allow(clippy::useless_conversion)]
        let perm = ShmPerm {
            uid: info.shm_perm.uid,
            gid: info.shm_perm.gid,
            cuid: info.shm_perm.cuid,
            cgid: info.shm_perm.cgid,
            mode: u32::from(info.shm_perm.mode),
        };
        if !shm_access_allowed(&perm, cred, read_only) {
            unsafe { libc::shmdt(addr) };
            return Err(ShmAttachError::Access);
        }
        // `size_t`, except `int` on OpenBSD.
        #[allow(clippy::useless_conversion)]
        let size = usize::try_from(info.shm_segsz).unwrap_or(0);
        if size == 0 {
            unsafe { libc::shmdt(addr) };
            return Err(ShmAttachError::ZeroSize);
        }
        Ok(Self {
            owner,
            size,
            read_only,
            addr,
            backing: MitShmBacking::Sysv,
        })
    }
}

impl MitShmSegment {
    /// View into the mapped memory. Lifetime is tied to `&self`, so callers
    /// may only borrow within their own request handler.
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: `addr` is non-null and valid for `size` bytes for the
        // lifetime of `self` (until Drop). Memory is shared across processes
        // but X server semantics expect us to read the snapshot from our
        // perspective synchronously inside a request handler.
        unsafe { std::slice::from_raw_parts(self.addr.cast::<u8>(), self.size) }
    }

    /// Mutable view into the mapped memory. Returns `None` for read-only
    /// segments — caller should reply `BadAccess`.
    pub fn as_mut_slice(&mut self) -> Option<&mut [u8]> {
        if self.read_only {
            return None;
        }
        // SAFETY: same as `as_slice`, plus the segment was mapped with
        // `PROT_WRITE` because `read_only == false`.
        Some(unsafe { std::slice::from_raw_parts_mut(self.addr.cast::<u8>(), self.size) })
    }
}

#[cfg(unix)]
impl Drop for MitShmSegment {
    fn drop(&mut self) {
        unsafe {
            match self.backing {
                MitShmBacking::Fd(fd) => {
                    libc::munmap(self.addr, self.size);
                    libc::close(fd);
                }
                MitShmBacking::Sysv => {
                    libc::shmdt(self.addr);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shm_access_matches_xorg() {
        let cred = |uid, gid| {
            Some(PeerCred {
                uid,
                gid,
                pid: None,
            })
        };
        let perm = |uid, gid, cuid, cgid, mode| ShmPerm {
            uid,
            gid,
            cuid,
            cgid,
            mode,
        };
        let rows = [
            (perm(10, 20, 30, 40, 0o000), cred(0, 0), false, true),
            (perm(10, 20, 30, 40, 0o600), cred(10, 99), false, true),
            (perm(10, 20, 30, 40, 0o400), cred(30, 99), false, false),
            (perm(10, 20, 30, 40, 0o400), cred(30, 99), true, true),
            (perm(10, 20, 30, 40, 0o066), cred(10, 99), false, false),
            (perm(10, 20, 30, 40, 0o060), cred(99, 20), false, true),
            (perm(10, 20, 30, 40, 0o046), cred(99, 40), false, false),
            (perm(10, 20, 30, 40, 0o004), cred(99, 99), true, true),
            (perm(10, 20, 30, 40, 0o004), cred(99, 99), false, false),
            (perm(10, 20, 30, 40, 0o660), None, true, false),
            (perm(10, 20, 30, 40, 0o666), None, false, true),
        ];
        for (p, c, ro, expected) in rows {
            assert_eq!(
                shm_access_allowed(&p, c, ro),
                expected,
                "{p:?} {c:?} ro={ro}"
            );
        }
    }
}
