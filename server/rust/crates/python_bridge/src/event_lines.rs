//! JSONL line framing for the maintained semantic index and event selector.
//! Clone the already-open Python descriptor so a rename cannot switch the
//! source generation between its stat/seek and the native reader.
use pyo3::{exceptions::PyValueError, prelude::*};
use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
#[cfg(unix)]
use std::os::fd::BorrowedFd;

#[pyclass]
pub struct NativeEventLines {
    reader: BufReader<File>,
    done: bool,
    require_newline: bool,
}

#[pymethods]
impl NativeEventLines {
    fn __iter__(self_: PyRef<'_, Self>) -> PyRef<'_, Self> {
        self_
    }

    fn __next__(&mut self) -> PyResult<Option<Vec<u8>>> {
        if self.done {
            return Ok(None);
        }
        let mut line = Vec::new();
        let count = self.reader.read_until(b'\n', &mut line)?;
        if count == 0 {
            self.done = true;
            return Ok(None);
        }
        if !line.ends_with(b"\n") {
            self.done = true;
            if self.require_newline {
                return Ok(None);
            }
        }
        Ok(Some(line))
    }
}

#[pyfunction]
#[pyo3(signature = (fd, start, require_newline=true))]
pub fn event_lines_fd(fd: i32, start: u64, require_newline: bool) -> PyResult<NativeEventLines> {
    if fd < 0 {
        return Err(PyValueError::new_err("invalid event file descriptor"));
    }
    // SAFETY: the caller owns an open file for the duration of this call.
    // try_clone_to_owned duplicates it before the Python object can close it.
    #[cfg(unix)]
    let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
    #[cfg(windows)]
    let borrowed = {
        // Resolve the descriptor in Python's own CRT before duplicating it.
        let handle = Python::attach(|py| {
            py.import("msvcrt")?
                .call_method1("get_osfhandle", (fd,))?
                .extract::<isize>()
        })?;
        if handle == 0 || handle == -1 {
            return Err(PyValueError::new_err("invalid event file handle"));
        }
        // SAFETY: Python owns this live file while the GIL is held.
        unsafe { std::os::windows::io::BorrowedHandle::borrow_raw(handle as _) }
    };
    let owned = borrowed.try_clone_to_owned()?;
    let mut file = File::from(owned);
    file.seek(SeekFrom::Start(start))?;
    Ok(NativeEventLines {
        reader: BufReader::new(file),
        done: false,
        require_newline,
    })
}
