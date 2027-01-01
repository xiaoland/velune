use reqwest::{Client, ClientBuilder};
#[derive(Clone)]
pub struct HttpClient {
    pub(crate) inner: Client,
}
impl HttpClient {
    pub fn new(builder: ClientBuilder) -> Result<Self, reqwest::Error> {
        builder
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .map(|inner| Self { inner })
    }
}
