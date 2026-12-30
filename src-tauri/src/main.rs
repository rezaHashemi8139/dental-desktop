// No console window on Windows in installed builds, debug ones too: only `pnpm start` has one. DO NOT REMOVE!!
#![cfg_attr(not(dev), windows_subsystem = "windows")]

fn main() {
    dental_lib::run()
}
