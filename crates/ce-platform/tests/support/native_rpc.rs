use serde::Serialize;

#[derive(Serialize)]
pub struct RpcEnvelope<'a, P> {
    pub method: &'a str,
    pub params: P,
}

/// Positional arguments sent by the archived Android guest-creation call.
pub fn android_guest<'a>(device: &'a str, instance: &'a str) -> impl Serialize + 'a {
    guest_with_revision(device, instance, "147219")
}

pub fn guest_with_revision<'a>(
    device: &'a str,
    instance: &'a str,
    revision: &'a str,
) -> impl Serialize + 'a {
    (
        "kindred",
        "en",
        "US",
        "production",
        "en",
        "BAKLAVA",
        "android",
        "",
        revision,
        1,
        device,
        "model",
        instance,
    )
}
