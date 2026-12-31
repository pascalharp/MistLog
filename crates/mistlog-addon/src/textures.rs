use mistlog_core::Profession;

pub const TEX_QUICK_ACCESS: &str = "TEX_MISTLOG_QA";
pub const TEX_QUICK_ACCESS_HOVER: &str = "TEX_MISTLOG_QA_HOVER";

const QUICK_ACCESS_PNG: &[u8] = include_bytes!("../../../assets/icons/quick_access.png");
const QUICK_ACCESS_HOVER_PNG: &[u8] =
    include_bytes!("../../../assets/icons/quick_access_hover.png");

/// Embedded core Guild Wars 2 boon icons matching [`mistlog_core::CoreBoons`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BoonIcon {
    Might,
    Fury,
    Quickness,
    Alacrity,
    Protection,
    Regeneration,
    Stability,
    Aegis,
    Vigor,
    Resolution,
    Swiftness,
    Resistance,
}

impl BoonIcon {
    /// Priority display order keeping the 7 most-checked raid boons leftmost.
    pub const ALL: [Self; 12] = [
        Self::Quickness,
        Self::Alacrity,
        Self::Might,
        Self::Fury,
        Self::Protection,
        Self::Stability,
        Self::Aegis,
        Self::Regeneration,
        Self::Vigor,
        Self::Resolution,
        Self::Swiftness,
        Self::Resistance,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Might => "Might",
            Self::Fury => "Fury",
            Self::Quickness => "Quickness",
            Self::Alacrity => "Alacrity",
            Self::Protection => "Protection",
            Self::Regeneration => "Regeneration",
            Self::Stability => "Stability",
            Self::Aegis => "Aegis",
            Self::Vigor => "Vigor",
            Self::Resolution => "Resolution",
            Self::Swiftness => "Swiftness",
            Self::Resistance => "Resistance",
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Quickness => "Qk",
            Self::Alacrity => "Al",
            Self::Might => "Mi",
            Self::Fury => "Fu",
            Self::Protection => "Pr",
            Self::Stability => "St",
            Self::Aegis => "Ae",
            Self::Regeneration => "Rg",
            Self::Vigor => "Vg",
            Self::Resolution => "Rs",
            Self::Swiftness => "Sw",
            Self::Resistance => "Rr",
        }
    }

    pub const fn is_stacking(self) -> bool {
        matches!(self, Self::Might | Self::Stability)
    }

    pub const fn unit_description(self) -> &'static str {
        match self {
            Self::Might => "Average stacks (max 25)",
            Self::Stability => "Average stacks",
            Self::Quickness
            | Self::Alacrity
            | Self::Fury
            | Self::Protection
            | Self::Aegis
            | Self::Regeneration
            | Self::Vigor
            | Self::Resolution
            | Self::Swiftness
            | Self::Resistance => "Duration uptime (%)",
        }
    }
}

#[cfg(test)]
pub fn quick_access_bytes() -> &'static [u8] {
    QUICK_ACCESS_PNG
}

#[cfg(test)]
pub fn quick_access_hover_bytes() -> &'static [u8] {
    QUICK_ACCESS_HOVER_PNG
}

#[allow(clippy::too_many_lines)]
pub fn profession_asset(spec: &Profession) -> Option<(&'static str, &'static [u8])> {
    Some(match spec {
        // Guardian
        Profession::Guardian => (
            "TEX_MISTLOG_SPEC_GUARDIAN",
            include_bytes!("../../../assets/icons/specs/guardian.png"),
        ),
        Profession::Dragonhunter => (
            "TEX_MISTLOG_SPEC_DRAGONHUNTER",
            include_bytes!("../../../assets/icons/specs/dragonhunter.png"),
        ),
        Profession::Firebrand => (
            "TEX_MISTLOG_SPEC_FIREBRAND",
            include_bytes!("../../../assets/icons/specs/firebrand.png"),
        ),
        Profession::Willbender => (
            "TEX_MISTLOG_SPEC_WILLBENDER",
            include_bytes!("../../../assets/icons/specs/willbender.png"),
        ),
        Profession::Luminary => (
            "TEX_MISTLOG_SPEC_LUMINARY",
            include_bytes!("../../../assets/icons/specs/luminary.png"),
        ),
        // Warrior
        Profession::Warrior => (
            "TEX_MISTLOG_SPEC_WARRIOR",
            include_bytes!("../../../assets/icons/specs/warrior.png"),
        ),
        Profession::Berserker => (
            "TEX_MISTLOG_SPEC_BERSERKER",
            include_bytes!("../../../assets/icons/specs/berserker.png"),
        ),
        Profession::Spellbreaker => (
            "TEX_MISTLOG_SPEC_SPELLBREAKER",
            include_bytes!("../../../assets/icons/specs/spellbreaker.png"),
        ),
        Profession::Bladesworn => (
            "TEX_MISTLOG_SPEC_BLADESWORN",
            include_bytes!("../../../assets/icons/specs/bladesworn.png"),
        ),
        Profession::Paragon => (
            "TEX_MISTLOG_SPEC_PARAGON",
            include_bytes!("../../../assets/icons/specs/paragon.png"),
        ),
        // Engineer
        Profession::Engineer => (
            "TEX_MISTLOG_SPEC_ENGINEER",
            include_bytes!("../../../assets/icons/specs/engineer.png"),
        ),
        Profession::Scrapper => (
            "TEX_MISTLOG_SPEC_SCRAPPER",
            include_bytes!("../../../assets/icons/specs/scrapper.png"),
        ),
        Profession::Holosmith => (
            "TEX_MISTLOG_SPEC_HOLOSMITH",
            include_bytes!("../../../assets/icons/specs/holosmith.png"),
        ),
        Profession::Mechanist => (
            "TEX_MISTLOG_SPEC_MECHANIST",
            include_bytes!("../../../assets/icons/specs/mechanist.png"),
        ),
        Profession::Amalgam => (
            "TEX_MISTLOG_SPEC_AMALGAM",
            include_bytes!("../../../assets/icons/specs/amalgam.png"),
        ),
        // Ranger
        Profession::Ranger => (
            "TEX_MISTLOG_SPEC_RANGER",
            include_bytes!("../../../assets/icons/specs/ranger.png"),
        ),
        Profession::Druid => (
            "TEX_MISTLOG_SPEC_DRUID",
            include_bytes!("../../../assets/icons/specs/druid.png"),
        ),
        Profession::Soulbeast => (
            "TEX_MISTLOG_SPEC_SOULBEAST",
            include_bytes!("../../../assets/icons/specs/soulbeast.png"),
        ),
        Profession::Untamed => (
            "TEX_MISTLOG_SPEC_UNTAMED",
            include_bytes!("../../../assets/icons/specs/untamed.png"),
        ),
        Profession::Galeshot => (
            "TEX_MISTLOG_SPEC_GALESHOT",
            include_bytes!("../../../assets/icons/specs/galeshot.png"),
        ),
        // Thief
        Profession::Thief => (
            "TEX_MISTLOG_SPEC_THIEF",
            include_bytes!("../../../assets/icons/specs/thief.png"),
        ),
        Profession::Daredevil => (
            "TEX_MISTLOG_SPEC_DAREDEVIL",
            include_bytes!("../../../assets/icons/specs/daredevil.png"),
        ),
        Profession::Deadeye => (
            "TEX_MISTLOG_SPEC_DEADEYE",
            include_bytes!("../../../assets/icons/specs/deadeye.png"),
        ),
        Profession::Specter => (
            "TEX_MISTLOG_SPEC_SPECTER",
            include_bytes!("../../../assets/icons/specs/specter.png"),
        ),
        Profession::Antiquary => (
            "TEX_MISTLOG_SPEC_ANTIQUARY",
            include_bytes!("../../../assets/icons/specs/antiquary.png"),
        ),
        // Elementalist
        Profession::Elementalist => (
            "TEX_MISTLOG_SPEC_ELEMENTALIST",
            include_bytes!("../../../assets/icons/specs/elementalist.png"),
        ),
        Profession::Tempest => (
            "TEX_MISTLOG_SPEC_TEMPEST",
            include_bytes!("../../../assets/icons/specs/tempest.png"),
        ),
        Profession::Weaver => (
            "TEX_MISTLOG_SPEC_WEAVER",
            include_bytes!("../../../assets/icons/specs/weaver.png"),
        ),
        Profession::Catalyst => (
            "TEX_MISTLOG_SPEC_CATALYST",
            include_bytes!("../../../assets/icons/specs/catalyst.png"),
        ),
        Profession::Evoker => (
            "TEX_MISTLOG_SPEC_EVOKER",
            include_bytes!("../../../assets/icons/specs/evoker.png"),
        ),
        // Mesmer
        Profession::Mesmer => (
            "TEX_MISTLOG_SPEC_MESMER",
            include_bytes!("../../../assets/icons/specs/mesmer.png"),
        ),
        Profession::Chronomancer => (
            "TEX_MISTLOG_SPEC_CHRONOMANCER",
            include_bytes!("../../../assets/icons/specs/chronomancer.png"),
        ),
        Profession::Mirage => (
            "TEX_MISTLOG_SPEC_MIRAGE",
            include_bytes!("../../../assets/icons/specs/mirage.png"),
        ),
        Profession::Virtuoso => (
            "TEX_MISTLOG_SPEC_VIRTUOSO",
            include_bytes!("../../../assets/icons/specs/virtuoso.png"),
        ),
        Profession::Troubadour => (
            "TEX_MISTLOG_SPEC_TROUBADOUR",
            include_bytes!("../../../assets/icons/specs/troubadour.png"),
        ),
        // Necromancer
        Profession::Necromancer => (
            "TEX_MISTLOG_SPEC_NECROMANCER",
            include_bytes!("../../../assets/icons/specs/necromancer.png"),
        ),
        Profession::Reaper => (
            "TEX_MISTLOG_SPEC_REAPER",
            include_bytes!("../../../assets/icons/specs/reaper.png"),
        ),
        Profession::Scourge => (
            "TEX_MISTLOG_SPEC_SCOURGE",
            include_bytes!("../../../assets/icons/specs/scourge.png"),
        ),
        Profession::Harbinger => (
            "TEX_MISTLOG_SPEC_HARBINGER",
            include_bytes!("../../../assets/icons/specs/harbinger.png"),
        ),
        Profession::Ritualist => (
            "TEX_MISTLOG_SPEC_RITUALIST",
            include_bytes!("../../../assets/icons/specs/ritualist.png"),
        ),
        // Revenant
        Profession::Revenant => (
            "TEX_MISTLOG_SPEC_REVENANT",
            include_bytes!("../../../assets/icons/specs/revenant.png"),
        ),
        Profession::Herald => (
            "TEX_MISTLOG_SPEC_HERALD",
            include_bytes!("../../../assets/icons/specs/herald.png"),
        ),
        Profession::Renegade => (
            "TEX_MISTLOG_SPEC_RENEGADE",
            include_bytes!("../../../assets/icons/specs/renegade.png"),
        ),
        Profession::Vindicator => (
            "TEX_MISTLOG_SPEC_VINDICATOR",
            include_bytes!("../../../assets/icons/specs/vindicator.png"),
        ),
        Profession::Conduit => (
            "TEX_MISTLOG_SPEC_CONDUIT",
            include_bytes!("../../../assets/icons/specs/conduit.png"),
        ),
        Profession::Unknown(_) => return None,
    })
}

pub fn boon_asset(boon: BoonIcon) -> (&'static str, &'static [u8]) {
    match boon {
        BoonIcon::Might => (
            "TEX_MISTLOG_BOON_MIGHT",
            include_bytes!("../../../assets/icons/boons/might.png"),
        ),
        BoonIcon::Fury => (
            "TEX_MISTLOG_BOON_FURY",
            include_bytes!("../../../assets/icons/boons/fury.png"),
        ),
        BoonIcon::Quickness => (
            "TEX_MISTLOG_BOON_QUICKNESS",
            include_bytes!("../../../assets/icons/boons/quickness.png"),
        ),
        BoonIcon::Alacrity => (
            "TEX_MISTLOG_BOON_ALACRITY",
            include_bytes!("../../../assets/icons/boons/alacrity.png"),
        ),
        BoonIcon::Protection => (
            "TEX_MISTLOG_BOON_PROTECTION",
            include_bytes!("../../../assets/icons/boons/protection.png"),
        ),
        BoonIcon::Regeneration => (
            "TEX_MISTLOG_BOON_REGENERATION",
            include_bytes!("../../../assets/icons/boons/regeneration.png"),
        ),
        BoonIcon::Stability => (
            "TEX_MISTLOG_BOON_STABILITY",
            include_bytes!("../../../assets/icons/boons/stability.png"),
        ),
        BoonIcon::Aegis => (
            "TEX_MISTLOG_BOON_AEGIS",
            include_bytes!("../../../assets/icons/boons/aegis.png"),
        ),
        BoonIcon::Vigor => (
            "TEX_MISTLOG_BOON_VIGOR",
            include_bytes!("../../../assets/icons/boons/vigor.png"),
        ),
        BoonIcon::Resolution => (
            "TEX_MISTLOG_BOON_RESOLUTION",
            include_bytes!("../../../assets/icons/boons/resolution.png"),
        ),
        BoonIcon::Swiftness => (
            "TEX_MISTLOG_BOON_SWIFTNESS",
            include_bytes!("../../../assets/icons/boons/swiftness.png"),
        ),
        BoonIcon::Resistance => (
            "TEX_MISTLOG_BOON_RESISTANCE",
            include_bytes!("../../../assets/icons/boons/resistance.png"),
        ),
    }
}

/// Preloads the two Quick Access top-bar icons asynchronously during addon `load()`.
pub fn preload_quick_access_textures() {
    nexus::texture::load_texture_from_memory(TEX_QUICK_ACCESS, QUICK_ACCESS_PNG, None);
    nexus::texture::load_texture_from_memory(TEX_QUICK_ACCESS_HOVER, QUICK_ACCESS_HOVER_PNG, None);
}

/// Lazily resolves a profession or elite specialization icon as an `imgui::TextureId`.
pub fn profession_texture(spec: &Profession) -> Option<nexus::imgui::TextureId> {
    let (id, bytes) = profession_asset(spec)?;
    nexus::texture::get_texture_or_create_from_memory(id, bytes).map(|tex| tex.id())
}

/// Lazily resolves a core boon icon as an `imgui::TextureId`.
pub fn boon_texture(boon: BoonIcon) -> Option<nexus::imgui::TextureId> {
    let (id, bytes) = boon_asset(boon);
    nexus::texture::get_texture_or_create_from_memory(id, bytes).map(|tex| tex.id())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

    fn png_dimensions(bytes: &[u8]) -> (u32, u32) {
        assert!(bytes.len() >= 24, "PNG too small: {} bytes", bytes.len());
        assert_eq!(&bytes[0..8], PNG_MAGIC, "invalid PNG magic bytes");
        assert_eq!(&bytes[12..16], b"IHDR", "missing PNG IHDR chunk");
        let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        (width, height)
    }

    #[test]
    fn quick_access_icons_are_64x64_pngs() {
        assert_eq!(png_dimensions(quick_access_bytes()), (64, 64));
        assert_eq!(png_dimensions(quick_access_hover_bytes()), (64, 64));
    }

    #[test]
    fn all_45_profession_and_spec_icons_are_32x32_pngs() {
        let all_specs = [
            Profession::Guardian,
            Profession::Dragonhunter,
            Profession::Firebrand,
            Profession::Willbender,
            Profession::Luminary,
            Profession::Warrior,
            Profession::Berserker,
            Profession::Spellbreaker,
            Profession::Bladesworn,
            Profession::Paragon,
            Profession::Engineer,
            Profession::Scrapper,
            Profession::Holosmith,
            Profession::Mechanist,
            Profession::Amalgam,
            Profession::Ranger,
            Profession::Druid,
            Profession::Soulbeast,
            Profession::Untamed,
            Profession::Galeshot,
            Profession::Thief,
            Profession::Daredevil,
            Profession::Deadeye,
            Profession::Specter,
            Profession::Antiquary,
            Profession::Elementalist,
            Profession::Tempest,
            Profession::Weaver,
            Profession::Catalyst,
            Profession::Evoker,
            Profession::Mesmer,
            Profession::Chronomancer,
            Profession::Mirage,
            Profession::Virtuoso,
            Profession::Troubadour,
            Profession::Necromancer,
            Profession::Reaper,
            Profession::Scourge,
            Profession::Harbinger,
            Profession::Ritualist,
            Profession::Revenant,
            Profession::Herald,
            Profession::Renegade,
            Profession::Vindicator,
            Profession::Conduit,
        ];
        assert_eq!(all_specs.len(), 45);
        for spec in all_specs {
            let (id, bytes) = profession_asset(&spec).unwrap();
            assert!(id.starts_with("TEX_MISTLOG_SPEC_"));
            assert_eq!(
                png_dimensions(bytes),
                (32, 32),
                "unexpected size for {}",
                spec.as_str()
            );
        }
        assert!(profession_asset(&Profession::Unknown("Foo".to_owned())).is_none());
    }

    #[test]
    fn all_12_boon_icons_are_32x32_pngs() {
        for boon in BoonIcon::ALL {
            let (id, bytes) = boon_asset(boon);
            assert!(id.starts_with("TEX_MISTLOG_BOON_"));
            assert_eq!(
                png_dimensions(bytes),
                (32, 32),
                "unexpected size for {boon:?}"
            );
        }
    }
}
