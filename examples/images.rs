use serde_json::json;
use typesafe_ai_rs::{BoxQuestion, Client, HeaderMap, Image, Noul, SystemOneRequest};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args()
        .nth(1)
        .ok_or("usage: images <path to a PNG or JPEG file>")?;

    // The API currently requires image requests to opt in with this header.
    let mut headers = HeaderMap::new();
    headers.insert("typesafe-danger-zone-images", "true".parse()?);
    let client = Client::builder().default_headers(headers).build()?;

    // The file is read once, by the first request, and reused by the second.
    let photo = Image::from_path(path);

    let response = client
        .system_one(
            SystemOneRequest::new(
                json!(["Here is a photo:", photo]),
                [("animal", Noul::new("Is there an animal in the photo?"))],
            )
            .attach(&photo),
        )
        .await?;
    println!("animal: {}", response.nouls()["animal"].noul);

    let response = client
        .system_one(
            SystemOneRequest::new(&photo, [("subject", BoxQuestion::new("The main subject"))])
                .model("jev-preview")
                .attach(&photo),
        )
        .await?;
    if let Some(subject) = response.boxes().get("subject") {
        println!(
            "subject: {:?} (confidence: {:?})",
            subject.coordinates, subject.confidence
        );
    }
    Ok(())
}
