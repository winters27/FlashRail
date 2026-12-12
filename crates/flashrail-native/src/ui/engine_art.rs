//! The icon a web search row wears: its engine's logo in the brand's own colours. Google's G in
//! its four colours, the Maps pin in its five and most of `engines::MARKS` in theirs sit on a
//! white tile and Kagi's on its yellow one, as each brand's own site icon does; DuckDuckGo's duck
//! fills its own orange disc. An engine with no mark
//! (Bing, an engine of the person's own) has no art here and keeps the browser's icon.
//!
//! Each path is on the 256-unit box in absolute M, L, C and Z commands, as `engines.rs` has them.
//! Every mark is its owner's trademark (`resources/NOTICE`).

use crate::ui::engines;

/// One engine's icon: the share of the tile its art fills, the tile's colour if one lies under
/// it, and its layers, the first at the bottom, each a colour (`0xRRGGBB`) and a path.
#[derive(Clone, Debug, PartialEq)]
pub struct EngineArt {
    pub share: f32,
    pub tile: Option<u32>,
    pub layers: Vec<(u32, &'static str)>,
}

/// How much of its white tile a logo fills.
const ON_TILE: f32 = 0.66;
/// The same, for a logo that is a disc.
const ROUND: f32 = 0.8;

const WHITE: u32 = 0xffffff;

/// Kagi's mark on its yellow tile.
const KAGI_INK: u32 = 0x191919;

/// The Maps pin's pieces, in its mark's order: the point, the lower left, the left, the right and
/// the top.
const MAPS: [u32; 5] = [0x34a853, 0xfbbc04, 0xea4335, 0x4285f4, 0x1a73e8];

const GOOGLE: [(u32, &str); 4] = [
    (0x4285f4, "M250.56,130.93C250.56,122.56 249.76,114.45 248.53,106.67L128.00,106.67L128.00,154.77L197.01,154.77C193.92,170.56 184.96,184.00 171.52,193.07L212.75,225.07C236.80,202.77 250.56,169.81 250.56,130.93Z"),
    (0x34a853, "M128.00,256.00C162.56,256.00 191.63,244.64 212.75,225.01L171.52,193.01C160.05,200.75 145.28,205.28 128.00,205.28C94.61,205.28 66.29,182.77 56.16,152.43L13.60,185.44C34.72,227.31 77.97,256.00 128.00,256.00Z"),
    (0xfbbc05, "M56.16,152.48C53.60,144.75 52.11,136.53 52.11,128.00C52.11,119.47 53.55,111.25 56.16,103.52L13.60,70.51C4.91,87.79 0.00,107.31 0.00,128.00C0.00,148.69 4.91,168.21 13.65,185.49L56.16,152.48Z"),
    (0xea4335, "M128.00,50.67C146.88,50.67 163.79,57.17 177.12,69.87L213.65,33.33C191.47,12.69 162.51,0.00 128.00,0.00C77.97,0.00 34.72,28.69 13.65,70.51L56.21,103.52C66.29,73.17 94.61,50.67 128.00,50.67Z"),
];

/// What shows through DuckDuckGo's one-colour mark: the white duck and ring, its beak, its bow.
const DUCK: [(u32, &str); 3] = [
    (0xffffff, "M128.00,4.00C196.48,4.00 252.00,59.52 252.00,128.00C252.00,196.48 196.48,252.00 128.00,252.00C59.52,252.00 4.00,196.48 4.00,128.00C4.00,59.52 59.52,4.00 128.00,4.00Z"),
    (0xfdd20a, "M164.00,122.21C172.57,121.22 180.97,119.16 189.02,116.06C196.98,113.01 199.78,113.70 200.77,115.50C201.83,117.56 200.58,120.97 197.78,124.14C192.49,130.19 182.92,134.91 166.06,136.27C160.23,136.74 155.08,136.52 150.65,136.33C142.23,135.96 136.36,135.70 133.23,140.49C131.18,143.67 132.79,151.14 149.09,153.50C160.71,155.18 171.25,154.01 178.93,153.14C185.79,152.39 190.38,151.88 191.43,153.88C193.67,158.17 180.81,166.75 158.73,166.93C140.06,166.12 129.99,162.40 123.71,158.98C118.00,148.00 127.00,124.00 164.00,122.21Z"),
    (0x67bd47, "M101.00,190.00L126.00,197.00L148.00,192.60L171.00,178.00C178.00,187.00 179.00,205.00 177.00,216.00L155.00,212.00L137.00,215.00L127.00,213.00L108.00,224.00C103.00,220.00 99.00,200.00 101.00,190.00Z"),
];

/// The art of the engine `id`, if it has a logo to draw.
pub fn art(id: &str) -> Option<EngineArt> {
    let mark = engines::mark(id)?;
    Some(match id {
        "google" => EngineArt {
            share: ON_TILE,
            tile: Some(WHITE),
            layers: GOOGLE.to_vec(),
        },
        "googlemaps" => EngineArt {
            share: 0.74,
            tile: Some(WHITE),
            layers: MAPS
                .into_iter()
                .zip(mark.path.split_inclusive('Z'))
                .collect(),
        },
        "kagi" => EngineArt {
            share: ON_TILE,
            tile: Some(mark.colour),
            layers: vec![(KAGI_INK, mark.path)],
        },
        "duckduckgo" => EngineArt {
            share: 1.0,
            tile: None,
            layers: DUCK.into_iter().chain([(mark.colour, mark.path)]).collect(),
        },
        _ => EngineArt {
            share: match id {
                "ecosia" | "github" | "reddit" => ROUND,
                _ => ON_TILE,
            },
            tile: Some(WHITE),
            layers: vec![(mark.colour, mark.path)],
        },
    })
}
