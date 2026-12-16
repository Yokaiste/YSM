#![forbid(unsafe_code)]

mod compatibility;
mod customization;
mod decks;
mod entities;
mod ui_dark_theme;
mod ui_welcome;

use ymb_sdk::GeneratorEntry;

fn main() {
    ymb_sdk::run(
        &[
            GeneratorEntry {
                name: "validate_entities",
                generate: entities::validate,
            },
            GeneratorEntry {
                name: "zombie_units",
                generate: entities::zombie_units,
            },
            GeneratorEntry {
                name: "zombie_ammunition",
                generate: entities::zombie_ammunition,
            },
            GeneratorEntry {
                name: "specialties",
                generate: compatibility::specialties,
            },
            GeneratorEntry {
                name: "decks",
                generate: decks::generate,
            },
            GeneratorEntry {
                name: "welcome_screen",
                generate: ui_welcome::generate,
            },
            GeneratorEntry {
                name: "dark_theme",
                generate: ui_dark_theme::generate,
            },
            GeneratorEntry {
                name: "sellable",
                generate: customization::sellable,
            },
        ],
        &[],
    );
}
