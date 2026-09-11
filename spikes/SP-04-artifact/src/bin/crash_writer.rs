use std::env;
use std::fs::File;
use std::io::Write;

#[path = "../store.rs"]
mod store;

use store::Store;

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 4 {
        eprintln!("usage: sp04-crash-writer <root> <artifact_id> <mode:mid-write|before-rename|after-rename>");
        std::process::exit(2);
    }
    let root = &args[1];
    let artifact_id = &args[2];
    let mode = &args[3];

    let store = Store::new(root);
    let payload = vec![7u8; 256 * 1024];

    match mode.as_str() {
        "mid-write" => {
            std::fs::write(
                store.inflight_path(artifact_id),
                format!("pid={}\n", std::process::id()),
            )
            .unwrap();
            let mut file = File::create(store.temp_path(artifact_id)).unwrap();
            file.write_all(&payload[..payload.len() / 2]).unwrap();
            file.flush().unwrap();
            println!("MARK reached=mid-write");
            std::io::stdout().flush().unwrap();
            std::process::abort();
        }
        "before-rename" => {
            store.write_temp(artifact_id, &payload);
            println!("MARK reached=before-rename");
            std::io::stdout().flush().unwrap();
            std::process::abort();
        }
        "after-rename" => {
            let temp = store.write_temp(artifact_id, &payload);
            let final_path = store.final_path(artifact_id);
            std::fs::create_dir_all(final_path.parent().unwrap()).unwrap();
            std::fs::rename(&temp, &final_path).unwrap();
            println!("MARK reached=after-rename");
            std::io::stdout().flush().unwrap();
            std::process::abort();
        }
        other => {
            eprintln!("unknown mode {other}");
            std::process::exit(2);
        }
    }
}
