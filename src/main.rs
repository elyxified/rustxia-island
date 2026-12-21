mod blob;
mod cava;
mod config;
mod hypr_ipc;
mod win_capture;
mod icons;
mod interaction;
mod ipc;
mod island;
mod lyrics;
mod main_cli;
mod media_assets;
mod renderer;
mod shapes;
mod shelf;
mod system;
mod text;
mod theme;
mod timer;
mod tokens;
mod wayland;

use anyhow::Result;


#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod glibc_mem {
    extern "C" {
        fn mallopt(param: i32, value: i32) -> i32;
        fn malloc_trim(pad: usize) -> i32;
    }
    const M_TRIM_THRESHOLD: i32 = -1;
    const M_MMAP_THRESHOLD: i32 = -3;
    const M_ARENA_MAX: i32 = -8;

    pub fn tune() {
        unsafe {
            mallopt(M_ARENA_MAX, 2);
            mallopt(M_MMAP_THRESHOLD, 65536);
            mallopt(M_TRIM_THRESHOLD, 65536);
        }
    }

    pub fn trim() {
        unsafe {
            malloc_trim(0);
        }
    }
}

pub fn trim_heap() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    glibc_mem::trim();
}

fn main() -> Result<()> {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    glibc_mem::tune();
    main_cli::run()
}
