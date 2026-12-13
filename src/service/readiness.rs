use std::{
    fs, io,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::PathBuf,
};

pub(super) struct PathWatch {
    path: PathBuf,
    socket: bool,
    stamp: Option<(u64, u64, i64, i64)>,
}

impl PathWatch {
    pub(super) fn socket(path: PathBuf) -> Self {
        Self::new(path, true)
    }

    pub(super) fn file(path: PathBuf) -> Self {
        Self::new(path, false)
    }

    fn new(path: PathBuf, socket: bool) -> Self {
        let mut watch = Self {
            path,
            socket,
            stamp: None,
        };
        watch.stamp = watch.stamp();
        watch
    }

    fn stamp(&self) -> Option<(u64, u64, i64, i64)> {
        let metadata = fs::metadata(&self.path).ok()?;
        if self.socket && !metadata.file_type().is_socket() {
            return None;
        }
        Some((
            metadata.dev(),
            metadata.ino(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        ))
    }

    pub(super) fn changed(&self) -> bool {
        self.stamp() != self.stamp
    }

    fn appeared(&self) -> bool {
        self.stamp().is_some_and(|stamp| Some(stamp) != self.stamp)
    }
}

pub(super) struct PiProcess {
    pub(super) pid: libc::pid_t,
    pub(super) registration: PathWatch,
    pub(super) socket: Option<PathWatch>,
}

impl PiProcess {
    fn changed(&self) -> bool {
        if self.registration.changed() || self.socket.as_ref().is_some_and(PathWatch::changed) {
            return true;
        }
        // Signal zero checks the specific PID without sending it a signal.
        let absent = unsafe { libc::kill(self.pid, 0) } == -1;
        absent && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }
}

pub(super) enum WaitFor {
    Channel(PathWatch),
    Pi {
        receiver: PathWatch,
        process: PiProcess,
    },
    PiSessionFile {
        receiver: PathWatch,
        file: PathBuf,
    },
}

impl WaitFor {
    pub(super) fn changed(&self) -> bool {
        match self {
            Self::Channel(socket) => socket.appeared(),
            Self::Pi { receiver, process } => receiver.changed() || process.changed(),
            Self::PiSessionFile { receiver, file } => receiver.appeared() || file.is_file(),
        }
    }
}
