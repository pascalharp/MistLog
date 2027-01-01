pub const ADDON_NAME: &str = "MistLog";
pub const ADDON_DIR_NAME: &str = "mistlog";
pub const QUICK_ACCESS_ID: &str = "QA_MISTLOG";
pub const KEYBIND_TOGGLE_ID: &str = "KB_MISTLOG_TOGGLE";
pub const REPO_URL: &str = "https://github.com/pascalharp/MistLog";

pub const EI_REPO: &str = "baaron4/GW2-Elite-Insights-Parser";
pub const EI_ASSET_NAME: &str = "GW2EICLI.zip";
pub const EI_WINDOWS_EXE: &str = "GuildWars2EliteInsights-CLI.exe";
pub const EI_VERSION_FILE: &str = "version.txt";
pub const EI_RELEASES_URL: &str =
    "https://github.com/baaron4/GW2-Elite-Insights-Parser/releases/latest";
pub const GITHUB_API_BASE_URL: &str = "https://api.github.com";
pub const USER_AGENT: &str = concat!(
    "MistLog/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/pascalharp/MistLog)"
);
pub const DEFAULT_EI_MEMORY_LIMIT_MB: u64 = 2048;
pub const DOTNET_DOWNLOAD_URL: &str = "https://dotnet.microsoft.com/download/dotnet/10.0";
pub const DOTNET_CHANNEL_VERSION: &str = "10.0";
pub const DOTNET_RELEASES_URL: &str =
    "https://builds.dotnet.microsoft.com/dotnet/release-metadata/10.0/releases.json";
pub const DOTNET_WIN_X64_RID: &str = "win-x64";
pub const DOTNET_WIN_X64_ZIP_NAME: &str = "dotnet-runtime-win-x64.zip";
pub const DOTNET_WINDOWS_EXE: &str = "dotnet.exe";
pub const DOTNET_VERSION_FILE: &str = "version.txt";

pub const DPS_REPORT_BASE_URL: &str = "https://dps.report";
pub const DPS_REPORT_FALLBACK_BASE_URL: &str = "https://b.dps.report";
pub const DPS_REPORT_MAX_FILE_BYTES: u64 = 100 * 1024 * 1024;
pub const DPS_REPORT_DETAILED_WVW_MAX_BYTES: u64 = 50 * 1024 * 1024;
pub const WINGMAN_BASE_URL: &str = "https://gw2wingman.nevermindcreations.de";

// Core Guild Wars 2 boon buff IDs
pub const BOON_MIGHT: u64 = 740;
pub const BOON_FURY: u64 = 725;
pub const BOON_QUICKNESS: u64 = 1187;
pub const BOON_ALACRITY: u64 = 30328;
pub const BOON_PROTECTION: u64 = 717;
pub const BOON_REGENERATION: u64 = 718;
pub const BOON_STABILITY: u64 = 1122;
pub const BOON_AEGIS: u64 = 743;
pub const BOON_VIGOR: u64 = 726;
pub const BOON_RESOLUTION: u64 = 873;
pub const BOON_SWIFTNESS: u64 = 719;
pub const BOON_RESISTANCE: u64 = 26980;

pub(crate) const COLOR_GUARDIAN: [f32; 3] = [
    0x72 as f32 / 255.0,
    0xC1 as f32 / 255.0,
    0xD9 as f32 / 255.0,
];
pub(crate) const COLOR_WARRIOR: [f32; 3] = [
    0xFF as f32 / 255.0,
    0xD1 as f32 / 255.0,
    0x66 as f32 / 255.0,
];
pub(crate) const COLOR_ENGINEER: [f32; 3] = [
    0xD0 as f32 / 255.0,
    0x9C as f32 / 255.0,
    0x59 as f32 / 255.0,
];
pub(crate) const COLOR_RANGER: [f32; 3] = [
    0x8C as f32 / 255.0,
    0xDC as f32 / 255.0,
    0x82 as f32 / 255.0,
];
pub(crate) const COLOR_THIEF: [f32; 3] = [
    0xC0 as f32 / 255.0,
    0x8F as f32 / 255.0,
    0x95 as f32 / 255.0,
];
pub(crate) const COLOR_ELEMENTALIST: [f32; 3] = [
    0xF6 as f32 / 255.0,
    0x8A as f32 / 255.0,
    0x87 as f32 / 255.0,
];
pub(crate) const COLOR_MESMER: [f32; 3] = [
    0xB6 as f32 / 255.0,
    0x79 as f32 / 255.0,
    0xD5 as f32 / 255.0,
];
pub(crate) const COLOR_NECROMANCER: [f32; 3] = [
    0x52 as f32 / 255.0,
    0xA7 as f32 / 255.0,
    0x6F as f32 / 255.0,
];
pub(crate) const COLOR_REVENANT: [f32; 3] = [
    0xD1 as f32 / 255.0,
    0x6E as f32 / 255.0,
    0x5A as f32 / 255.0,
];
pub(crate) const COLOR_UNKNOWN: [f32; 3] = [0.75, 0.75, 0.75];

/// Returns the standard Guild Wars 2 RGB color (`0.0..=1.0`) for a core profession or elite spec
/// without heap allocation for known specializations.
pub fn profession_color_rgb(profession: &str) -> [f32; 3] {
    crate::model::Profession::from_ei_name(profession).color_rgb()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Profession;

    #[test]
    fn maps_core_and_elite_specs_case_insensitively() {
        assert_eq!(profession_color_rgb("Guardian"), COLOR_GUARDIAN);
        assert_eq!(profession_color_rgb("FIREBRAND"), COLOR_GUARDIAN);
        assert_eq!(profession_color_rgb("berserker"), COLOR_WARRIOR);
        assert_eq!(profession_color_rgb("Mechanist"), COLOR_ENGINEER);
        assert_eq!(profession_color_rgb("Soulbeast"), COLOR_RANGER);
        assert_eq!(profession_color_rgb("Specter"), COLOR_THIEF);
        assert_eq!(profession_color_rgb("Weaver"), COLOR_ELEMENTALIST);
        assert_eq!(profession_color_rgb("Chronomancer"), COLOR_MESMER);
        assert_eq!(profession_color_rgb("Harbinger"), COLOR_NECROMANCER);
        assert_eq!(profession_color_rgb("Vindicator"), COLOR_REVENANT);
    }

    #[test]
    fn maps_visions_of_eternity_elite_specs_and_round_trips_names() {
        let cases = [
            ("Luminary", COLOR_GUARDIAN),
            ("Paragon", COLOR_WARRIOR),
            ("Amalgam", COLOR_ENGINEER),
            ("Galeshot", COLOR_RANGER),
            ("Antiquary", COLOR_THIEF),
            ("Evoker", COLOR_ELEMENTALIST),
            ("Troubadour", COLOR_MESMER),
            ("Ritualist", COLOR_NECROMANCER),
            ("Conduit", COLOR_REVENANT),
        ];

        for (name, color) in cases {
            let spec = Profession::from_ei_name(name);
            assert_eq!(spec.as_str(), name);
            assert_eq!(spec.color_rgb(), color);
        }
    }

    #[test]
    fn unknown_profession_returns_neutral_fallback() {
        assert_eq!(profession_color_rgb("UnknownSpec"), COLOR_UNKNOWN);
        assert_eq!(profession_color_rgb(""), COLOR_UNKNOWN);
        assert_eq!(
            Profession::from_ei_name(""),
            Profession::Unknown("Unknown".to_owned())
        );
    }
}
