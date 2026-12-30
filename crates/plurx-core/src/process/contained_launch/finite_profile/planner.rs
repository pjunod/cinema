//! Fixed current-image worker. The caller retains original profile and domain
//! custody across prepare, exec, and checked close.

use super::*;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

pub(crate) const FIXED_PLANNER_WORKER_ARG: &str = "--plurx-owned-planner-worker-v2";
// PPW2: two document extents and the scalar source projection. The public worker
// contract checks this same sum at compile time.
pub(crate) const FIXED_PLANNER_INPUT_MAX_BYTES: u64 = 2 * 1024 * 1024 + 16 * 1024 * 1024 + 29;
pub(crate) const FIXED_PLANNER_RECIPE_INPUT_MAX_BYTES: u64 =
    FIXED_PLANNER_INPUT_MAX_BYTES + 64 * 1024;

const MAX_MAPS_BYTES: usize = 256 * 1024;
const LOADER: &[u8] = b"ld-linux-x86-64.so.2";
const LOAD_IMAGES: [&[u8]; 4] = [LOADER, b"libc.so.6", b"libm.so.6", b"libgcc_s.so.1"];
const SYSTEM_DIRS: [&[u8]; 6] = [
    b"/lib",
    b"/lib64",
    b"/lib/x86_64-linux-gnu",
    b"/usr/lib",
    b"/usr/lib64",
    b"/usr/lib/x86_64-linux-gnu",
];
const REQUIRED_SEALS: libc::c_int =
    libc::F_SEAL_SEAL | libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_WRITE;

impl FiniteNativeProfile {
    /// Requested launch storage and descriptors. This covers the bounded
    /// parent mapping scan but does not measure loader or worker process peaks.
    pub(crate) fn fixed_planner_allowance() -> Option<FiniteNativeAllowance> {
        if !cfg!(target_env = "gnu") || unsafe { libc::geteuid() } == 0 {
            return None;
        }
        let (domain_bytes, _) = super::super::fixed_version_domain_projection();
        let profile_bytes = std::mem::size_of::<Self>()
            + (MAX_OBJECTS + 2 * 2) * std::mem::size_of::<File>()
            + INTERPRETER_PATH_LIMIT
            + MAX_MAPS_BYTES
            + 1
            + MAX_STRING_BYTES
            + MAX_STRINGS * (std::mem::size_of::<CString>() + 2 * std::mem::size_of::<usize>())
            + std::mem::size_of::<OwnedContainedChild>();
        // Includes retained domain interfaces, verification readers, seed,
        // pidfds, three pipe pairs, six child copies, ruleset, original null,
        // executable, retained input copy, maps, interpreter and three DSOs.
        const HANDLES: u64 = 16 + 3 + 1 + 2 + 6 + 6 + 1 + 3 + 1 + 4;
        Some(FiniteNativeAllowance {
            handles: HANDLES,
            requested_bytes: domain_bytes.checked_add(profile_bytes as u64)?,
        })
    }

    /// No caller-distilled executable, command, environment or library path
    /// crosses this profile. The original request file must already be sealed.
    pub(crate) fn prepare_fixed_planner(&mut self, input: &File) -> io::Result<()> {
        self.prepare_planner(input, check_input)
    }

    pub(crate) fn prepare_fixed_planner_recipe(&mut self, input: &File) -> io::Result<()> {
        self.prepare_planner(input, |file| {
            check_input_with_limit(file, FIXED_PLANNER_RECIPE_INPUT_MAX_BYTES)
        })
    }

    fn prepare_planner(
        &mut self,
        input: &File,
        check: impl FnOnce(&File) -> io::Result<()>,
    ) -> io::Result<()> {
        if Self::fixed_planner_allowance().is_none() {
            return Err(unsupported(
                "fixed planner requires an unprivileged launcher",
            ));
        }
        if self.close_failed
            || self.spec.is_some()
            || self.executable.is_some()
            || self.input.is_some()
            || self.interpreter.is_some()
            || !self.finite_inputs.is_empty()
            || !self.objects.is_empty()
            || self.sandbox.is_some()
        {
            return Err(io::Error::other(
                "original fixed planner profile is already prepared",
            ));
        }
        check(input)?;
        self.finite_inputs.push(input.try_clone()?);
        self.executable = Some(File::open("/proc/self/exe")?);
        let (executable, interpreter_path) = {
            let executable = self
                .executable
                .as_ref()
                .expect("original planner executable");
            if !executable.metadata()?.is_file() {
                return Err(unsupported(
                    "current planner executable is not a regular file",
                ));
            }
            let path = interpreter_path(executable)?.ok_or_else(|| {
                unsupported("current planner executable has no glibc interpreter")
            })?;
            (executable.metadata()?, path)
        };
        if system_image_name(&interpreter_path) != Some(LOADER) {
            return Err(unsupported(
                "current planner interpreter is outside the fixed loader profile",
            ));
        }
        self.interpreter = Some(File::open(&interpreter_path)?);
        let maps = self.read_planner_maps()?;
        let images = mapped_images(&maps)?;
        check_mapped_file(
            self.interpreter
                .as_ref()
                .expect("original planner interpreter"),
            images[0],
        )?;
        // The discovered path is also checked against an exact, fixed system
        // directory and filename before any open. Each held file must be the
        // device/inode this daemon actually mapped.
        for image in images.into_iter().skip(1) {
            self.objects.push(File::open(image.path)?);
            let library = self.objects.last().expect("original planner library");
            check_mapped_file(library, image)?;
            let metadata = library.metadata()?;
            if metadata.dev() == executable.dev() && metadata.ino() == executable.ino() {
                return Err(unsupported(
                    "planner library aliases the current executable",
                ));
            }
        }
        self.input = Some(File::open("/dev/null")?);
        let arguments = [EXECUTABLE, FIXED_PLANNER_WORKER_ARG]
            .into_iter()
            .map(CString::new)
            .collect::<Result<_, _>>()?;
        let environment = ENVIRONMENT
            .into_iter()
            .map(CString::new)
            .collect::<Result<_, _>>()?;
        self.spec = Some(SealedLaunchSpec {
            executable: self.executable.take().expect("original planner executable"),
            input: self.input.take().expect("original planner null input"),
            arguments,
            environment,
            sandbox: None,
            inherit_executable: false,
            finite_inputs: std::mem::replace(&mut self.finite_inputs, Vec::with_capacity(2)),
        });
        let spec = self.spec.as_mut().expect("original planner launch profile");
        spec.validate()?;
        // fd 3 is already open and inherited. It needs no path access, even
        // when the loader searches /proc/self/fd.
        let libraries = [&self.objects[0], &self.objects[1], &self.objects[2]];
        sandbox::PreparedSandbox::prepare_in_place(
            &mut spec.sandbox,
            &spec.executable,
            &spec.input,
            self.interpreter.as_slice(),
            &libraries,
        )
    }

    fn read_planner_maps(&mut self) -> io::Result<Vec<u8>> {
        self.objects.push(File::open("/proc/self/maps")?);
        let result = read_maps(self.objects.last().expect("original planner maps"));
        let file = self.objects.pop().expect("original planner maps");
        if let Err(error) = super::super::close_original(file) {
            self.close_failed = true;
            return Err(error);
        }
        result
    }
}

fn unsupported(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, message)
}

fn filesystem_type(file: &File) -> io::Result<libc::c_long> {
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    if unsafe { libc::fstatfs(file.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { stat.assume_init() }.f_type)
}

fn check_input(file: &File) -> io::Result<()> {
    check_input_with_limit(file, FIXED_PLANNER_INPUT_MAX_BYTES)
}

fn check_input_with_limit(file: &File, max_bytes: u64) -> io::Result<()> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "invalid fixed planner memfd");
    let descriptor = file.as_raw_fd();
    let flags = unsafe { libc::fcntl(descriptor, libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    let seals = unsafe { libc::fcntl(descriptor, libc::F_GET_SEALS) };
    let metadata = file.metadata()?;
    if flags & libc::O_ACCMODE != libc::O_RDONLY
        || seals < 0
        || seals & REQUIRED_SEALS != REQUIRED_SEALS
        || !metadata.is_file()
        || !(1..=max_bytes).contains(&metadata.len())
        || filesystem_type(file)? != libc::TMPFS_MAGIC
        || !std::fs::read_link(format!("/proc/self/fd/{descriptor}"))?
            .as_os_str()
            .as_bytes()
            .starts_with(b"/memfd:")
    {
        return Err(invalid());
    }
    Ok(())
}

fn read_maps(mut file: &File) -> io::Result<Vec<u8>> {
    if filesystem_type(file)? != libc::PROC_SUPER_MAGIC {
        return Err(unsupported("planner mapping provenance requires procfs"));
    }
    let mut maps = vec![0; MAX_MAPS_BYTES + 1];
    let mut used = 0;
    while used < maps.len() {
        let read = file.read(&mut maps[used..])?;
        if read == 0 {
            break;
        }
        used += read;
    }
    maps.truncate(used);
    if maps.len() > MAX_MAPS_BYTES || maps.last() != Some(&b'\n') {
        return Err(unsupported(
            "planner mapping inventory exceeds the fixed limit",
        ));
    }
    Ok(maps)
}

fn system_image_name(path: &Path) -> Option<&[u8]> {
    let directory = path.parent()?.as_os_str().as_bytes();
    SYSTEM_DIRS
        .contains(&directory)
        .then_some(path.file_name()?.as_bytes())
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct MappedImage<'a> {
    path: &'a Path,
    dev: libc::dev_t,
    inode: u64,
}

fn mapped_images(maps: &[u8]) -> io::Result<[MappedImage<'_>; 4]> {
    let unsupported_map = || unsupported("unrecognized current planner image mapping");
    let mut images = [None; LOAD_IMAGES.len()];
    for mut line in maps
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        let mut take_field = || {
            let end = line.iter().position(u8::is_ascii_whitespace)?;
            let field = &line[..end];
            line = line[end..].trim_ascii_start();
            Some(field)
        };
        let _range = take_field().ok_or_else(unsupported_map)?;
        let permissions = take_field().ok_or_else(unsupported_map)?;
        let _offset = take_field().ok_or_else(unsupported_map)?;
        let device = take_field().ok_or_else(unsupported_map)?;
        // Anonymous mappings have no path, and their inode is the final field.
        let Some(inode) = take_field() else { continue };
        if permissions != b"r-xp" {
            continue;
        }
        let deleted = line.ends_with(b" (deleted)");
        let path = line.strip_suffix(b" (deleted)").unwrap_or(line);
        let path = Path::new(std::ffi::OsStr::from_bytes(path));
        let Some(index) = LOAD_IMAGES
            .iter()
            .position(|name| Some(*name) == path.file_name().map(std::ffi::OsStr::as_bytes))
        else {
            continue;
        };
        if deleted || system_image_name(path) != Some(LOAD_IMAGES[index]) {
            return Err(unsupported_map());
        }
        let device = std::str::from_utf8(device).map_err(|_| unsupported_map())?;
        let (major, minor) = device.split_once(':').ok_or_else(unsupported_map)?;
        let major = u32::from_str_radix(major, 16).map_err(|_| unsupported_map())?;
        let minor = u32::from_str_radix(minor, 16).map_err(|_| unsupported_map())?;
        let inode = std::str::from_utf8(inode)
            .map_err(|_| unsupported_map())?
            .parse::<u64>()
            .map_err(|_| unsupported_map())?;
        let image = MappedImage {
            path,
            dev: libc::makedev(major, minor),
            inode,
        };
        if inode == 0 || images[index].is_some_and(|previous| previous != image) {
            return Err(unsupported_map());
        }
        images[index] = Some(image);
    }
    let [Some(loader), Some(libc), Some(libm), Some(libgcc)] = images else {
        return Err(unsupported_map());
    };
    Ok([loader, libc, libm, libgcc])
}

fn check_mapped_file(file: &File, image: MappedImage<'_>) -> io::Result<()> {
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.uid() != 0
        || metadata.mode() & 0o022 != 0
        || metadata.dev() != image.dev
        || metadata.ino() != image.inode
    {
        return Err(unsupported(
            "original planner loader object differs from the current mapping",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn planner_profile_accepts_only_a_bounded_readonly_sealed_memfd() {
        let raw = unsafe {
            libc::memfd_create(
                c"plurx-planner-profile-test".as_ptr(),
                libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
            )
        };
        assert!(raw >= 0);
        let writable = unsafe { File::from_raw_fd(raw) };
        writable.set_len(12).expect("fixture extent");
        let readonly = File::open(format!("/proc/self/fd/{raw}")).expect("read-only fixture");
        assert_eq!(
            check_input(&readonly).expect_err("unsealed").kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            unsafe { libc::fcntl(raw, libc::F_ADD_SEALS, REQUIRED_SEALS) },
            0
        );
        assert_eq!(
            check_input(&writable).expect_err("writable").kind(),
            io::ErrorKind::InvalidInput
        );
        check_input(&readonly).expect("immutable read-only memfd");

        let raw = unsafe {
            libc::memfd_create(
                c"plurx-oversize-planner-profile-test".as_ptr(),
                libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
            )
        };
        assert!(raw >= 0);
        let oversize = unsafe { File::from_raw_fd(raw) };
        oversize
            .set_len(FIXED_PLANNER_INPUT_MAX_BYTES + 1)
            .expect("sparse oversized fixture");
        assert_eq!(
            unsafe { libc::fcntl(raw, libc::F_ADD_SEALS, REQUIRED_SEALS) },
            0
        );
        let readonly = File::open(format!("/proc/self/fd/{raw}")).expect("read-only fixture");
        assert_eq!(
            check_input(&readonly).expect_err("oversize").kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn planner_profile_requires_exact_unambiguous_system_image_mappings() {
        let fixture = "1-2 r--p 0000 00:00 0
2-3 r-xp 1000 08:02 60 /usr/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2
3-4 r-xp 1000 08:02 61 /usr/lib/x86_64-linux-gnu/libc.so.6
4-5 r-xp 1000 08:02 62 /usr/lib64/libm.so.6
5-6 r-xp 1000 08:02 63 /usr/lib64/libgcc_s.so.1
";
        let [loader, libc, libm, libgcc] =
            mapped_images(fixture.as_bytes()).expect("known system images");
        assert_eq!(loader.dev, libc::makedev(8, 2));
        assert_eq!(
            [loader.inode, libc.inode, libm.inode, libgcc.inode],
            [60, 61, 62, 63]
        );
        for replacement in [
            "08:02 63 /tmp/libgcc_s.so.1",
            "08:02 63 /usr/lib64/libgcc_s.so.1 (deleted)",
            "08:02 63 /usr/lib64/libgcc_s.so.1\n6-7 r-xp 1000 08:02 64 /usr/lib64/libgcc_s.so.1",
        ] {
            assert!(mapped_images(
                fixture
                    .replace("08:02 63 /usr/lib64/libgcc_s.so.1", replacement)
                    .as_bytes()
            )
            .is_err());
        }
    }
}
