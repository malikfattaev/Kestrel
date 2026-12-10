//! What the About window lists about this computer, read from the kernel and the system.

use std::fs;

use gtk::prelude::*;
use gtk::{gio, glib};

/// (title, value) rows; anything that cannot be read is left out.
pub fn details() -> Vec<(&'static str, String)> {
    [
        ("Computer", computer()),
        ("Processor", Some(processor())),
        ("Memory", memory()),
        ("Disk", disk()),
        ("Kernel", kernel()),
        ("Built on", base()),
    ]
    .into_iter()
    .filter_map(|(title, value)| Some((title, value?)))
    .collect()
}

fn read(path: &str) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// The value of the first `key: value` line with this key, as in /proc/cpuinfo.
fn field(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        (name.trim() == key).then(|| value.trim().to_owned())
    })
}

fn computer() -> Option<String> {
    read("/sys/devices/virtual/dmi/id/product_name")
}

/// The processor's name where the kernel knows it (x86), else its cores and architecture
/// (ARM reports no name).
fn processor() -> String {
    let name = read("/proc/cpuinfo").and_then(|cpuinfo| field(&cpuinfo, "model name"));
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    match name {
        Some(name) => format!("{name} · {cores} cores"),
        None => format!("{cores} cores · {}", std::env::consts::ARCH),
    }
}

/// Memory rounded up to whole gigabytes, as it is sold: the kernel reports a little less
/// than is installed.
fn memory() -> Option<String> {
    let kilobytes: f64 = field(&read("/proc/meminfo")?, "MemTotal")?
        .trim_end_matches("kB")
        .trim()
        .parse()
        .ok()?;
    Some(format!("{} GB", (kilobytes / 1024.0 / 1024.0).ceil()))
}

fn disk() -> Option<String> {
    let info = gio::File::for_path("/")
        .query_filesystem_info("filesystem::size,filesystem::free", gio::Cancellable::NONE)
        .ok()?;
    let size = info.attribute_uint64("filesystem::size");
    let free = info.attribute_uint64("filesystem::free");
    (size > 0).then(|| {
        format!(
            "{} · {} free",
            glib::format_size(size),
            glib::format_size(free)
        )
    })
}

fn kernel() -> Option<String> {
    Some(format!("Linux {}", read("/proc/sys/kernel/osrelease")?))
}

fn base() -> Option<String> {
    let os_release = read("/etc/os-release").or_else(|| read("/usr/lib/os-release"))?;
    let name = os_release
        .lines()
        .find_map(|line| line.strip_prefix("PRETTY_NAME="))?;
    Some(name.trim_matches('"').to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_fields() {
        let text = "processor\t: 0\nmodel name\t: Ryzen 7\nMemTotal:  3993736 kB";
        assert_eq!(field(text, "model name").as_deref(), Some("Ryzen 7"));
        assert_eq!(field(text, "MemTotal").as_deref(), Some("3993736 kB"));
        assert_eq!(field(text, "flags"), None);
    }
}
