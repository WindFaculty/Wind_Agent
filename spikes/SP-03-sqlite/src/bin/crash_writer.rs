use std::env;
use std::io::Write;

#[path = "../schema.rs"]
mod schema;

use rusqlite::Connection;

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 4 {
        eprintln!("usage: sp03-crash-writer <db> <mode:mid-tx|after-commit> <session_id> [synchronous]");
        std::process::exit(2);
    }
    let db = &args[1];
    let mode = &args[2];
    let session_id = &args[3];
    let synchronous = args.get(4).map(String::as_str).unwrap_or("NORMAL");

    let connection = Connection::open(db).expect("open db");
    schema::configure(&connection, synchronous).expect("configure");
    schema::ensure_schema(&connection).expect("schema");

    connection
        .execute("BEGIN IMMEDIATE", [])
        .expect("begin immediate");
    schema::insert_session_and_event(&connection, session_id, 1, "session.created", "{}")
        .expect("insert");

    match mode.as_str() {
        "mid-tx" => {
            println!("MARK reached=mid-tx-before-commit");
            std::io::stdout().flush().unwrap();
            std::process::abort();
        }
        "after-commit" => {
            connection.execute("COMMIT", []).expect("commit");
            println!("MARK reached=after-commit");
            std::io::stdout().flush().unwrap();
            std::process::abort();
        }
        other => {
            eprintln!("unknown mode {other}");
            std::process::exit(2);
        }
    }
}
