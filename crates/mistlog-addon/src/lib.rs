mod textures;

#[cfg(windows)]
mod addon {
    use nexus::{AddonFlags, UpdateProvider};

    fn load() {
        crate::textures::preload_quick_access_textures();
        tracing::info!("MistLog addon stub loaded");
    }

    fn unload() {
        tracing::info!("MistLog addon stub unloaded");
    }

    nexus::export! {
        name: "MistLog",
        signature: -0x4D49_5354,
        flags: AddonFlags::None,
        load,
        unload,
        provider: UpdateProvider::GitHub,
    }
}
