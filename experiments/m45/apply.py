"""Apply the PageRoost research hook to a clean, disposable Firecracker checkout."""
from pathlib import Path
from subprocess import check_output

REV = "2877ca690fcb45557ec9322bd5cca36a5883d941"
if check_output(["git", "rev-parse", "HEAD"], text=True).strip() != REV or check_output(
    ["git", "status", "--porcelain"]
):
    raise SystemExit("expected clean Firecracker " + REV)


def insert(path, anchor, addition):
    file = Path("src", path)
    text = file.read_text()
    if text.count(anchor) != 1:
        raise SystemExit(f"unexpected {file}")
    file.write_text(text.replace(anchor, addition + anchor))


insert("firecracker/src/main.rs", '            .arg(Argument::new("boot-timer")',
       '            .arg(Argument::new("pageroost-prefault").takes_value(false).help("Experimentally prefault sparse x86 snapshots."))\n')
insert("firecracker/src/main.rs", '    let boot_timer_enabled = arguments.flag_present("boot-timer");',
       '''    #[cfg(target_arch = "x86_64")]
    if arguments.flag_present("pageroost-prefault") {
        vmm::pageroost::enable();
    }
''')
insert("vmm/src/lib.rs", 'pub mod builder;', '''#[cfg(target_arch = "x86_64")]
pub mod pageroost;
''')
insert("vmm/src/builder.rs", '    vm.restore_memory_regions(guest_memory, &microvm_state.vm_state.memory)',
       '''    #[cfg(target_arch = "x86_64")]
    let backing = if uffd.is_none() && vcpu_count == 1 {
        crate::pageroost::backing(&guest_memory)
    } else {
        None
    };
''')
insert("vmm/src/builder.rs", '    // KVM runs the guest clocks from the moment they are restored.',
       '''    #[cfg(target_arch = "x86_64")]
    if let Some(file) = backing {
        crate::pageroost::prime(&file, &vcpus[0].kvm_vcpu.fd);
    }

''')
with Path("src/vmm/src/pageroost.rs").open("x") as out:
    out.write(Path(__file__).with_name("pageroost.rs").read_text())
    out.write('\n#[cfg(test)]\nmod tests;\n')
tests = Path("src/vmm/src/pageroost/tests.rs")
tests.parent.mkdir()
tests.write_text(Path(__file__).with_name("tests.rs").read_text())
