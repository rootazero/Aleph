//! Conservative checks for the native loader, without running the program.
use anyhow::{ensure, Result};
use object::{Architecture, Object, ObjectKind};

pub(super) fn validate(bytes: &[u8]) -> Result<()> {
    let file = object::File::parse(bytes)?;
    ensure!(
        file.kind() == ObjectKind::Executable && file.entry() != 0,
        "expected native executable"
    );
    ensure!(
        matches!(
            (std::env::consts::ARCH, file.architecture()),
            ("aarch64", Architecture::Aarch64) | ("x86_64", Architecture::X86_64)
        ),
        "unsupported executable architecture"
    );
    match file {
        #[cfg(target_os = "macos")]
        object::File::MachO64(file) => {
            use object::read::macho::LoadCommandVariant as Command;
            let mut commands = file.macho_load_commands()?;
            let mut linker = false;
            while let Some(command) = commands.next()? {
                match command.variant()? {
                    Command::Dylib(lib) => {
                        let path =
                            std::str::from_utf8(command.string(file.endian(), lib.dylib.name)?)?;
                        ensure!(
                            (path.starts_with("/usr/lib/") || path.starts_with("/System/Library/"))
                                && !path.split('/').any(|s| matches!(s, "." | "..")),
                            "external dylib dependency"
                        );
                    }
                    Command::LoadDylinker(loader) => {
                        ensure!(
                            !linker
                                && command.string(file.endian(), loader.name)? == b"/usr/lib/dyld",
                            "unsupported dynamic loader"
                        );
                        linker = true;
                    }
                    Command::EntryPoint(_)
                    | Command::Segment64(..)
                    | Command::Symtab(_)
                    | Command::Dysymtab(_)
                    | Command::Uuid(_)
                    | Command::LinkeditData(_)
                    | Command::DyldInfo(_)
                    | Command::VersionMin(_)
                    | Command::SourceVersion(_)
                    | Command::BuildVersion(..) => (),
                    _ => anyhow::bail!("unverified Mach-O load command"),
                }
            }
            ensure!(linker, "missing system dynamic loader");
        }
        #[cfg(target_os = "linux")]
        object::File::Elf64(file) => {
            use object::read::elf::ProgramHeader;
            for segment in file.elf_program_headers() {
                ensure!(
                    !matches!(
                        segment.p_type(file.endian()),
                        object::elf::PT_DYNAMIC | object::elf::PT_INTERP
                    ),
                    "only static ELF executables are supported"
                );
            }
        }
        #[cfg(windows)]
        object::File::Pe64(file) => {
            ensure!(
                file.delay_load_import_table()?.is_none()
                    && file
                        .data_directory(object::pe::IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR)
                        .is_none(),
                "unsupported PE loader"
            );
            for library in file.import_libraries()? {
                let name = library?.name().to_ascii_lowercase();
                ensure!(
                    matches!(
                        name.as_slice(),
                        b"kernel32.dll"
                            | b"ntdll.dll"
                            | b"advapi32.dll"
                            | b"user32.dll"
                            | b"ws2_32.dll"
                            | b"bcrypt.dll"
                            | b"bcryptprimitives.dll"
                            | b"ucrtbase.dll"
                            | b"msvcrt.dll"
                            | b"userenv.dll"
                    ),
                    "unverified PE import"
                );
            }
        }
        _ => anyhow::bail!("unsupported native executable format"),
    }
    Ok(())
}
