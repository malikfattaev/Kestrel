<div align="center">

# Kestrel

**A lightweight, friendly Linux distribution built on Arch.**

Fresh like Arch. Calm like it just works.

</div>

---

## About

Kestrel is an Arch-based distribution with its own desktop shell written in Rust.
The goal: a system that stays light on resources but is comfortable from the first boot.

## Repository layout

| Folder       | What lives there                                      |
|--------------|-------------------------------------------------------|
| `shell/`     | Rust shell: desktop, taskbar, start menu, about       |
| `iso/`       | archiso profile used to build the installable image   |
| `packages/`  | PKGBUILDs for Kestrel's own packages                  |
| `branding/`  | Logo, wallpapers and themes                           |
| `scripts/`   | Helper scripts: build the ISO, run the VM             |
| `docs/`      | Documentation and design notes                        |

## Status

Early development. Not ready for daily use yet.

## License

Kestrel is free software, released under the
[GNU General Public License v3.0 or later](LICENSE).

You may use, study, share and change Kestrel. If you distribute Kestrel or a modified
version of it, you must release its full source code under the same license, so Kestrel
and everything built from it stays open.

This covers Kestrel's own code: the shell, scripts and configuration in this repository.
The packages Kestrel ships, such as the Linux kernel or Firefox, keep their own licenses.

The Kestrel name and logo identify the official project. Forks are welcome under a
name of their own.
