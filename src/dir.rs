//! Directory listing with sizes. On macOS one `getattrlistbulk` call returns the
//! type, allocated size and link count of hundreds of entries, which is far cheaper
//! than `readdir` plus one `lstat` per file. Other filesystems fall back to that.

use std::cell::RefCell;
use std::ffi::CString;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

pub struct Entry<'a> {
    pub name: &'a [u8],
    pub is_dir: bool,
    pub ino: u64,
    pub nlink: u64,
    pub alloc: u64,
}

const VDIR: u32 = 2;
const BUF_SIZE: usize = 512 * 1024;

thread_local! {
    static BUF: RefCell<Vec<u8>> = RefCell::new(vec![0u8; BUF_SIZE]);
}

pub fn for_each_entry(path: &Path, mut f: impl FnMut(Entry<'_>)) -> io::Result<()> {
    match bulk(path, &mut f) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied || e.kind() == io::ErrorKind::NotFound => Err(e),
        Err(_) => portable(path, &mut f),
    }
}

fn portable(path: &Path, f: &mut impl FnMut(Entry<'_>)) -> io::Result<()> {
    for entry in std::fs::read_dir(path)? {
        let Ok(entry) = entry else { continue };
        let Ok(md) = entry.metadata() else { continue };
        let name = entry.file_name();
        f(Entry {
            name: name.as_bytes(),
            is_dir: md.is_dir(),
            ino: md.ino(),
            nlink: md.nlink(),
            alloc: md.blocks() * 512,
        });
    }
    Ok(())
}

fn bulk(path: &Path, f: &mut impl FnMut(Entry<'_>)) -> io::Result<()> {
    let c = CString::new(path.as_os_str().as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let fd = unsafe {
        libc::open(
            c.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let res = BUF.with(|buf| bulk_fd(fd, &mut buf.borrow_mut(), f));
    unsafe { libc::close(fd) };
    res
}

fn bulk_fd(fd: i32, buf: &mut [u8], f: &mut impl FnMut(Entry<'_>)) -> io::Result<()> {
    let mut attrs = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_RETURNED_ATTRS
            | libc::ATTR_CMN_NAME
            | libc::ATTR_CMN_OBJTYPE
            | libc::ATTR_CMN_FILEID,
        volattr: 0,
        dirattr: 0,
        fileattr: libc::ATTR_FILE_LINKCOUNT | libc::ATTR_FILE_ALLOCSIZE,
        forkattr: 0,
    };
    loop {
        let n = unsafe {
            libc::getattrlistbulk(
                fd,
                &mut attrs as *mut _ as *mut libc::c_void,
                buf.as_mut_ptr() as *mut libc::c_void,
                buf.len(),
                0,
            )
        };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        if n == 0 {
            return Ok(());
        }
        let mut cursor = Cursor { buf, pos: 0 };
        for _ in 0..n {
            let start = cursor.pos;
            let len = cursor.u32() as usize;
            let returned: libc::attribute_set_t = cursor.read();
            let mut name: &[u8] = b"";
            if returned.commonattr & libc::ATTR_CMN_NAME != 0 {
                let at = cursor.pos;
                let r: libc::attrreference_t = cursor.read();
                let s = (at as i64 + r.attr_dataoffset as i64) as usize;
                let e = s + r.attr_length as usize;
                name = &cursor.buf[s..e];
                if let Some(nul) = name.iter().position(|&b| b == 0) {
                    name = &name[..nul];
                }
            }
            let objtype = if returned.commonattr & libc::ATTR_CMN_OBJTYPE != 0 {
                cursor.u32()
            } else {
                0
            };
            let ino = if returned.commonattr & libc::ATTR_CMN_FILEID != 0 {
                cursor.u64()
            } else {
                0
            };
            let nlink = if returned.fileattr & libc::ATTR_FILE_LINKCOUNT != 0 {
                cursor.u32() as u64
            } else {
                1
            };
            let alloc = if returned.fileattr & libc::ATTR_FILE_ALLOCSIZE != 0 {
                cursor.u64()
            } else {
                0
            };
            if !name.is_empty() {
                f(Entry {
                    name,
                    is_dir: objtype == VDIR,
                    ino,
                    nlink,
                    alloc,
                });
            }
            cursor.pos = start + len;
        }
    }
}

struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl Cursor<'_> {
    fn read<T: Copy>(&mut self) -> T {
        let size = std::mem::size_of::<T>();
        let v = unsafe { std::ptr::read_unaligned(self.buf[self.pos..self.pos + size].as_ptr() as *const T) };
        self.pos += size;
        v
    }
    fn u32(&mut self) -> u32 {
        self.read()
    }
    fn u64(&mut self) -> u64 {
        self.read()
    }
}
