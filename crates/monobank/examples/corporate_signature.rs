//! monoКЕП: ask a client to sign a document with their qualified electronic signature in
//! the monobank app, follow the request, cancel it, and read the bank's callback.
//!
//! ```sh
//! export MONO_CORPORATE_KEY_FILE=private.pem
//! # A PDF's DSTU 7564:2014 (Kupyna-256) hash, 64 hex digits:
//! cargo run -p monobank --example corporate_signature --features corporate -- \
//!     sign "Supply agreement" <hash> https://example.com/agreement.pdf
//! cargo run -p monobank --example corporate_signature --features corporate -- wait <request id>
//! cargo run -p monobank --example corporate_signature --features corporate -- cancel <request id>
//! ```
//!
//! The SDK does not compute the hash: use a library or a tool that implements
//! DSTU 7564:2014 (Kupyna-256) over the document's bytes. Nothing here moves money. The
//! signers' names and taxpayer numbers are never printed.

use std::time::Duration;

use monobank::corporate::signature::{
    Document, DocumentType, SignatureRequest, SignatureRequestId, parse_callback,
};
use monobank::corporate::{Client, CorporateKey};

// region: create
async fn sign(
    client: &Client,
    name: &str,
    hash: &str,
    link: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    // `hashType` Dstu256 (Kupyna-256) is the default; up to 10 documents per request.
    let request = SignatureRequest::new([Document::new(name, hash, DocumentType::Pdf).link(link)])
        // Where the app sends the client after signing.
        .redirect_url("https://example.com/signed");
    let created = client.create_signature(&request).await?;
    // Show it as a QR code, or open it on the client's phone. It works for 3 days.
    println!("Ask the client to open {}", created.deeplink);
    println!("The request's id: {}", created.request_id);
    Ok(())
}
// endregion

// region: wait
/// Asks until no document waits any more (signed, cancelled or expired), for an hour at
/// most: then `wait` can be run again.
async fn wait(client: &Client, id: &SignatureRequestId) -> Result<(), Box<dyn std::error::Error>> {
    let give_up = tokio::time::Instant::now() + Duration::from_secs(60 * 60);
    loop {
        let status = client.signature_status(id).await?;
        // A request holds 1 to 10 documents; with none listed nothing would ever finish.
        if status.documents.is_empty() {
            return Err("the bank listed no documents for this request".into());
        }
        if status.is_finished() {
            for document in &status.documents {
                // Each signer's `signature` is base64: keep it with the document. It can
                // be checked at https://czo.gov.ua/verify.
                println!(
                    "{}: {}, {} signature(s)",
                    document.name,
                    document.status,
                    document.signers.len()
                );
            }
            println!(
                "{}",
                if status.is_signed() {
                    "Every document is signed."
                } else {
                    "Not every document was signed."
                }
            );
            return Ok(());
        }
        if tokio::time::Instant::now() >= give_up {
            return Err("still waiting for a signature after an hour; run `wait` later".into());
        }
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
}
// endregion

// region: cancel
async fn cancel(
    client: &Client,
    id: &SignatureRequestId,
) -> Result<(), Box<dyn std::error::Error>> {
    // The documents become `canceled` and the deeplink stops working.
    client.cancel_signature(id).await?;
    println!("Cancelled.");
    Ok(())
}
// endregion

// region: callback
/// The POST to `SignatureRequest::callback_url`, in any framework: the status to answer
/// with comes back. Anyone who knows the URL can post one, so the callback only says
/// which request to ask the bank about.
async fn on_callback(client: &Client, body: &[u8]) -> u16 {
    let Ok(callback) = parse_callback(body) else {
        return 400;
    };
    match client.signature_status(callback.request_id()).await {
        Ok(status) if status.is_signed() => {
            println!("{} is signed (the bank says so)", status.request_id);
            200
        }
        Ok(_) => 200,
        // The bank could not be asked: a 5xx makes the callback come again (if the bank
        // repeats it; the spec does not say), and `wait` covers it either way.
        Err(_) => 503,
    }
}
// endregion

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let key_file =
        std::env::var("MONO_CORPORATE_KEY_FILE").map_err(|_| "set MONO_CORPORATE_KEY_FILE")?;
    let client = Client::new(CorporateKey::from_pem_file(key_file)?);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["sign", name, hash, link] => sign(&client, name, hash, link).await,
        ["wait", id] => wait(&client, &SignatureRequestId::new(*id)).await,
        ["cancel", id] => cancel(&client, &SignatureRequestId::new(*id)).await,
        // A callback body from a file, to try the handler: answers 400 for anything else.
        ["callback", file] => {
            let status = on_callback(&client, &std::fs::read(file)?).await;
            println!("answer {status}");
            Ok(())
        }
        _ => Err("unknown command; see the top of this file".into()),
    }
}
