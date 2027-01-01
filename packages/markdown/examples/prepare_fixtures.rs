use serde_json::{Value, json};

fn main() {
    let mut args = std::env::args().skip(1);
    let file = args.next().expect("fixture path");
    let data = std::fs::read(file).expect("read fixtures");
    let samples: Vec<Value> = serde_json::from_slice(&data).expect("read fixture array");
    let mut output = serde_json::Map::new();
    let sources = samples.iter().map(|sample| {
        sample["source"]
            .as_str()
            .expect("fixture source")
            .to_owned()
    });
    for source in sources.chain(args) {
        if let Some(prepared) = velune_markdown::prepare(&source) {
            output.insert(
                source,
                json!({ "source": prepared.source, "marker": prepared.marker }),
            );
        }
    }
    println!("{}", Value::Object(output));
}
