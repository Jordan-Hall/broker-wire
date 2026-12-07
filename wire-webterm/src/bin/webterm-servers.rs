//! List a broker's server names from a configured directory service, so callers can offer them rather than
//! asking anyone to type one exactly right.
//!
//! ```sh
//! BROKER=ExampleBroker webterm-servers
//! ```

#[tokio::main]
async fn main() {
    let company = std::env::var("BROKER").unwrap_or_else(|_| "ExampleBroker".into());
    match broker_wire_webterm::search::list_servers(&company).await {
        Ok(names) => {
            println!("{} server(s) for {company}:", names.len());
            for n in names {
                println!("  {n}");
            }
        }
        Err(e) => {
            eprintln!("FAILED {e}");
            std::process::exit(1);
        }
    }
}
