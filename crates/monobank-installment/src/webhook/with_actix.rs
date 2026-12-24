//! Red-run stub: the signature only, no behaviour.
use super::Receiver;
impl Receiver {
    /// Stub.
    pub fn into_actix_resource<F, Fut, E>(self, path: &str, handler: F) -> actix_web::Resource
    where
        F: Fn(crate::order::OrderStateInfo) -> Fut + Clone + Send + Sync + 'static,
        Fut: Future<Output = Result<(), E>> + Send + 'static,
        E: Into<Box<dyn std::error::Error + Send + Sync + 'static>> + Send + 'static,
    {
        let _ = (self, handler);
        actix_web::web::resource(path)
    }
}
