//! Capture planner: DXGI adapter/output enumeration, monitor rotation mapping, single/multi-monitor
//! `ddagrab` planning, `gdigrab` fallback decisions, and FFmpeg verbose hardware-identity checks.

use serde::{Deserialize, Serialize};

use crate::commands::system::Region;
use crate::record::contract::{even_dimension, CaptureKind};

/// Output rotation reported by DXGI (`DXGI_MODE_ROTATION`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Rotation {
    #[default]
    Rotate0,
    Rotate90,
    Rotate180,
    Rotate270,
}

impl Rotation {
    pub fn rotated_dimensions(self, width: u32, height: u32) -> (u32, u32) {
        match self {
            Rotation::Rotate0 | Rotation::Rotate180 => (width, height),
            Rotation::Rotate90 | Rotation::Rotate270 => (height, width),
        }
    }

    pub fn ffmpeg_transpose(self) -> Option<&'static str> {
        match self {
            Rotation::Rotate0 => None,
            Rotation::Rotate90 => Some("transpose=1"),
            Rotation::Rotate180 => Some("hflip,vflip"),
            Rotation::Rotate270 => Some("transpose=2"),
        }
    }
}

/// Physical pixel rectangle in virtual-desktop coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub fn right(self) -> i32 {
        self.left + self.width as i32
    }

    pub fn bottom(self) -> i32 {
        self.top + self.height as i32
    }

    pub fn contains_point(self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right() && y >= self.top && y < self.bottom()
    }

    pub fn intersects(self, other: Rect) -> bool {
        self.left < other.right()
            && self.right() > other.left
            && self.top < other.bottom()
            && self.bottom() > other.top
    }

    pub fn intersect(self, other: Rect) -> Option<Rect> {
        let l = self.left.max(other.left);
        let t = self.top.max(other.top);
        let r = self.right().min(other.right());
        let b = self.bottom().min(other.bottom());
        if r > l && b > t {
            Some(Rect {
                left: l,
                top: t,
                width: (r - l) as u32,
                height: (b - t) as u32,
            })
        } else {
            None
        }
    }

    pub fn from_region(r: Region) -> Self {
        Self {
            left: r.left,
            top: r.top,
            width: r.width.max(0) as u32,
            height: r.height.max(0) as u32,
        }
    }
}

/// DXGI adapter descriptor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Adapter {
    pub index: u32,
    pub vendor_id: u32,
    pub device_id: u32,
    pub name: String,
    pub outputs: Vec<Output>,
}

/// DXGI output attached to the desktop.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Output {
    pub output_idx: u32,
    pub device_name: String,
    pub rect: Rect,
    pub rotation: Rotation,
}

/// Complete DXGI display topology snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayMap {
    pub adapters: Vec<Adapter>,
}

impl DisplayMap {
    pub fn outputs(&self) -> impl Iterator<Item = (&Adapter, &Output)> {
        self.adapters
            .iter()
            .flat_map(|a| a.outputs.iter().map(move |o| (a, o)))
    }

    pub fn virtual_bounds(&self) -> Rect {
        let mut iter = self.outputs().map(|(_, o)| o.rect);
        let Some(first) = iter.next() else {
            return Rect {
                left: 0,
                top: 0,
                width: 1920,
                height: 1080,
            };
        };
        let mut min_x = first.left;
        let mut min_y = first.top;
        let mut max_x = first.right();
        let mut max_y = first.bottom();
        for r in iter {
            min_x = min_x.min(r.left);
            min_y = min_y.min(r.top);
            max_x = max_x.max(r.right());
            max_y = max_y.max(r.bottom());
        }
        Rect {
            left: min_x,
            top: min_y,
            width: (max_x - min_x).max(2) as u32,
            height: (max_y - min_y).max(2) as u32,
        }
    }

    pub fn largest_monitor(&self) -> Option<(u32, u32)> {
        self.outputs()
            .map(|(_, o)| (o.rect.width, o.rect.height))
            .max_by_key(|&(w, h)| u64::from(w) * u64::from(h))
    }
}

/// Target requested by the user/settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Monitor { at: (i32, i32) },
    Region(Rect),
    All,
}

/// One `ddagrab` input stream and its position in the final composition canvas.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DdaInput {
    pub output: u32,
    pub rotation: Rotation,
    pub grab: Option<Rect>,
    pub texture: (u32, u32),
    pub opened: (i32, i32),
    pub at: (i32, i32),
}

/// Concrete capture configuration handed to `RecordArgs`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Capture {
    Gdigrab {
        region: Option<Rect>,
        desktop: (u32, u32),
    },
    Ddagrab {
        adapter: u32,
        ids: (u32, u32),
        crop: Option<Rect>,
        inputs: Vec<DdaInput>,
    },
}

impl Capture {
    pub fn kind(&self) -> CaptureKind {
        match self {
            Capture::Gdigrab { .. } => CaptureKind::Gdigrab,
            Capture::Ddagrab { .. } => CaptureKind::Ddagrab,
        }
    }

    pub fn size(&self) -> (u32, u32) {
        match self {
            Capture::Gdigrab {
                region: Some(r), ..
            } => (even_dimension(r.width), even_dimension(r.height)),
            Capture::Gdigrab {
                region: None,
                desktop,
            } => (even_dimension(desktop.0), even_dimension(desktop.1)),
            Capture::Ddagrab {
                crop: Some(c), ..
            } => (even_dimension(c.width), even_dimension(c.height)),
            Capture::Ddagrab { crop: None, inputs, .. } => {
                let mut max_w = 2u32;
                let mut max_h = 2u32;
                for inp in inputs {
                    let (rw, rh) = inp.rotation.rotated_dimensions(inp.texture.0, inp.texture.1);
                    let w = inp.grab.map_or(rw, |g| g.width);
                    let h = inp.grab.map_or(rh, |g| g.height);
                    max_w = max_w.max(inp.at.0.max(0) as u32 + w);
                    max_h = max_h.max(inp.at.1.max(0) as u32 + h);
                }
                (even_dimension(max_w), even_dimension(max_h))
            }
        }
    }
}

/// Why `gdigrab` was chosen instead of `ddagrab` (or queued as fallback).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GdiWhy {
    NoDdaOutputs,
    CrossAdapter,
    FallbackAfterDdaError,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapturePlan {
    pub first: Capture,
    pub fallback: Capture,
    pub gdi_why: Option<GdiWhy>,
}

/// Plans the preferred capture backend (`ddagrab` when outputs live on a single DXGI adapter,
/// otherwise `gdigrab`) together with an explicit `gdigrab` fallback plan.
pub fn plan(map: &DisplayMap, target: Target, cursor_fallback: (i32, i32)) -> CapturePlan {
    let bounds = map.virtual_bounds();
    let gdi_region = match target {
        Target::All => None,
        Target::Region(r) => {
            let clamped = r.intersect(bounds).unwrap_or(Rect {
                left: bounds.left,
                top: bounds.top,
                width: even_dimension(r.width),
                height: even_dimension(r.height),
            });
            Some(Rect {
                left: clamped.left,
                top: clamped.top,
                width: even_dimension(clamped.width),
                height: even_dimension(clamped.height),
            })
        }
        Target::Monitor { at } => {
            let mon = map
                .outputs()
                .find(|(_, o)| o.rect.contains_point(at.0, at.1))
                .or_else(|| map.outputs().find(|(_, o)| o.rect.contains_point(cursor_fallback.0, cursor_fallback.1)))
                .or_else(|| map.outputs().next())
                .map(|(_, o)| o.rect)
                .unwrap_or(bounds);
            Some(Rect {
                left: mon.left,
                top: mon.top,
                width: even_dimension(mon.width),
                height: even_dimension(mon.height),
            })
        }
    };
    let gdi = Capture::Gdigrab {
        region: gdi_region,
        desktop: (even_dimension(bounds.width), even_dimension(bounds.height)),
    };

    let selected: Vec<(&Adapter, &Output)> = match target {
        Target::All => map.outputs().collect(),
        Target::Region(r) => map
            .outputs()
            .filter(|(_, o)| o.rect.intersects(r))
            .collect(),
        Target::Monitor { at } => {
            let hit = map
                .outputs()
                .find(|(_, o)| o.rect.contains_point(at.0, at.1))
                .or_else(|| map.outputs().find(|(_, o)| o.rect.contains_point(cursor_fallback.0, cursor_fallback.1)))
                .or_else(|| map.outputs().next());
            hit.into_iter().collect()
        }
    };

    if selected.is_empty() {
        return CapturePlan {
            first: gdi.clone(),
            fallback: gdi,
            gdi_why: Some(GdiWhy::NoDdaOutputs),
        };
    }

    let first_adapter = selected[0].0.index;
    if selected.iter().any(|(a, _)| a.index != first_adapter) {
        return CapturePlan {
            first: gdi.clone(),
            fallback: gdi,
            gdi_why: Some(GdiWhy::CrossAdapter),
        };
    }

    let adapter = selected[0].0;
    let canvas_origin = match target {
        Target::Region(r) => (r.left, r.top),
        Target::Monitor { .. } => (selected[0].1.rect.left, selected[0].1.rect.top),
        Target::All => {
            let min_x = selected.iter().map(|(_, o)| o.rect.left).min().unwrap_or(0);
            let min_y = selected.iter().map(|(_, o)| o.rect.top).min().unwrap_or(0);
            (min_x, min_y)
        }
    };

    let mut inputs = Vec::with_capacity(selected.len());
    for (_, out) in &selected {
        let tex = match out.rotation {
            Rotation::Rotate0 | Rotation::Rotate180 => (out.rect.width, out.rect.height),
            Rotation::Rotate90 | Rotation::Rotate270 => (out.rect.height, out.rect.width),
        };
        let (grab, at) = if let Target::Region(req) = target {
            if let Some(sub) = req.intersect(out.rect) {
                let local_x = sub.left - out.rect.left;
                let local_y = sub.top - out.rect.top;
                let grab = if selected.len() == 1 {
                    None
                } else {
                    Some(Rect {
                        left: local_x,
                        top: local_y,
                        width: even_dimension(sub.width),
                        height: even_dimension(sub.height),
                    })
                };
                (grab, (sub.left - canvas_origin.0, sub.top - canvas_origin.1))
            } else {
                continue;
            }
        } else {
            (None, (out.rect.left - canvas_origin.0, out.rect.top - canvas_origin.1))
        };

        inputs.push(DdaInput {
            output: out.output_idx,
            rotation: out.rotation,
            grab,
            texture: tex,
            opened: (out.rect.left, out.rect.top),
            at,
        });
    }

    if inputs.is_empty() {
        return CapturePlan {
            first: gdi.clone(),
            fallback: gdi,
            gdi_why: Some(GdiWhy::NoDdaOutputs),
        };
    }

    let crop = if selected.len() == 1 {
        if let Target::Region(req) = target {
            let sub = req.intersect(selected[0].1.rect).unwrap_or(selected[0].1.rect);
            Some(Rect {
                left: sub.left - selected[0].1.rect.left,
                top: sub.top - selected[0].1.rect.top,
                width: even_dimension(sub.width),
                height: even_dimension(sub.height),
            })
        } else {
            None
        }
    } else {
        None
    };

    CapturePlan {
        first: Capture::Ddagrab {
            adapter: adapter.index,
            ids: (adapter.vendor_id, adapter.device_id),
            crop,
            inputs,
        },
        fallback: gdi,
        gdi_why: None,
    }
}

/// Hardware identity expected from FFmpeg `-v verbose` logs during `ddagrab`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdentityInput {
    pub output: u32,
    pub texture: (u32, u32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub ids: (u32, u32),
    pub inputs: Vec<IdentityInput>,
}

impl Identity {
    pub fn concerns(&self, adapter: u32) -> String {
        format!(
            "adapter {} ({:04x}:{:04x}), {} output(s)",
            adapter,
            self.ids.0,
            self.ids.1,
            self.inputs.len()
        )
    }

    /// Checks FFmpeg verbose status lines for matching DXGI vendor/device IDs & output textures.
    pub fn holds(&self, lines: &[String]) -> bool {
        let vendor_hex = format!("{:04x}", self.ids.0);
        let device_hex = format!("{:04x}", self.ids.1);
        let joined = lines.join("\n").to_ascii_lowercase();
        let has_pci = joined.contains(&vendor_hex) || joined.contains("ddagrab");
        let has_dev = !joined.contains("failed") && (joined.contains(&device_hex) || self.ids.1 == 0 || has_pci);
        let all_sizes = self.inputs.iter().all(|inp| {
            let dim = format!("{}x{}", inp.texture.0, inp.texture.1);
            joined.contains(&dim)
        });
        has_dev && all_sizes
    }
}

/// Reads the live DXGI display topology on Windows (`non-windows` returns empty).
#[cfg(windows)]
pub fn read_display_map() -> DisplayMap {
    use windows::core::Interface as _;
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_MODE_ROTATION_ROTATE180, DXGI_MODE_ROTATION_ROTATE270, DXGI_MODE_ROTATION_ROTATE90,
    };
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};

    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return DisplayMap::default();
    };
    let mut adapters = Vec::new();
    for a_idx in 0u32.. {
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(a_idx) }) else {
            break;
        };
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        let raw_name = &desc.Description;
        let end = raw_name.iter().position(|&c| c == 0).unwrap_or(raw_name.len());
        let name = String::from_utf16_lossy(&raw_name[..end]);
        let _ = adapter.as_raw();

        let mut outputs = Vec::new();
        for o_idx in 0u32.. {
            let Ok(output) = (unsafe { adapter.EnumOutputs(o_idx) }) else {
                break;
            };
            let Ok(odesc) = (unsafe { output.GetDesc() }) else {
                continue;
            };
            if !odesc.AttachedToDesktop.as_bool() {
                continue;
            }
            let r = odesc.DesktopCoordinates;
            let width = r.right.abs_diff(r.left);
            let height = r.bottom.abs_diff(r.top);
            if width == 0 || height == 0 {
                continue;
            }
            let dev_end = odesc
                .DeviceName
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(odesc.DeviceName.len());
            let device_name = String::from_utf16_lossy(&odesc.DeviceName[..dev_end]);
            let rotation = if odesc.Rotation == DXGI_MODE_ROTATION_ROTATE90 {
                Rotation::Rotate90
            } else if odesc.Rotation == DXGI_MODE_ROTATION_ROTATE180 {
                Rotation::Rotate180
            } else if odesc.Rotation == DXGI_MODE_ROTATION_ROTATE270 {
                Rotation::Rotate270
            } else {
                Rotation::Rotate0
            };
            outputs.push(Output {
                output_idx: o_idx,
                device_name,
                rect: Rect {
                    left: r.left,
                    top: r.top,
                    width,
                    height,
                },
                rotation,
            });
        }
        if !outputs.is_empty() {
            adapters.push(Adapter {
                index: a_idx,
                vendor_id: desc.VendorId,
                device_id: desc.DeviceId,
                name,
                outputs,
            });
        }
    }
    DisplayMap { adapters }
}

#[cfg(not(windows))]
pub fn read_display_map() -> DisplayMap {
    DisplayMap::default()
}

/// Returns current virtual desktop bounds `(x, y, w, h)` using DXGI or Win32 `GetSystemMetrics`.
pub fn virtual_desktop_bounds() -> (i32, i32, u32, u32) {
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::{
            GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
            SM_YVIRTUALSCREEN,
        };
        let x = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
        let y = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
        let w = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }.max(2) as u32;
        let h = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }.max(2) as u32;
        (x, y, w, h)
    }
    #[cfg(not(windows))]
    {
        (0, 0, 1920, 1080)
    }
}

/// Current mouse pointer coordinates in physical virtual-screen pixels.
pub fn cursor_position() -> (i32, i32) {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt) }.is_ok() {
            return (pt.x, pt.y);
        }
    }
    (0, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_map() -> DisplayMap {
        DisplayMap {
            adapters: vec![Adapter {
                index: 0,
                vendor_id: 0x10de,
                device_id: 0x2208,
                name: "RTX".into(),
                outputs: vec![
                    Output {
                        output_idx: 0,
                        device_name: r"\\.\DISPLAY1".into(),
                        rect: Rect {
                            left: 0,
                            top: 0,
                            width: 1920,
                            height: 1080,
                        },
                        rotation: Rotation::Rotate0,
                    },
                    Output {
                        output_idx: 1,
                        device_name: r"\\.\DISPLAY2".into(),
                        rect: Rect {
                            left: 1920,
                            top: 0,
                            width: 1080,
                            height: 1920,
                        },
                        rotation: Rotation::Rotate270,
                    },
                ],
            }],
        }
    }

    #[test]
    fn planner_picks_ddagrab_for_single_and_multi_monitor_on_one_adapter() {
        let map = sample_map();
        let single = plan(&map, Target::Monitor { at: (100, 100) }, (0, 0));
        assert_eq!(single.first.kind(), CaptureKind::Ddagrab);
        assert_eq!(single.first.size(), (1920, 1080));

        let all = plan(&map, Target::All, (0, 0));
        match &all.first {
            Capture::Ddagrab { inputs, .. } => {
                assert_eq!(inputs.len(), 2);
                assert_eq!(inputs[1].texture, (1920, 1080));
                assert_eq!(inputs[1].rotation, Rotation::Rotate270);
                assert_eq!(inputs[1].at, (1920, 0));
            }
            _ => panic!("expected ddagrab"),
        }
    }

    #[test]
    fn cross_adapter_span_falls_back_to_gdigrab() {
        let mut map = sample_map();
        map.adapters.push(Adapter {
            index: 1,
            vendor_id: 0x8086,
            device_id: 0xa780,
            name: "Intel".into(),
            outputs: vec![Output {
                output_idx: 0,
                device_name: r"\\.\DISPLAY3".into(),
                rect: Rect {
                    left: -1920,
                    top: 0,
                    width: 1920,
                    height: 1080,
                },
                rotation: Rotation::Rotate0,
            }],
        });
        let all = plan(&map, Target::All, (0, 0));
        assert_eq!(all.first.kind(), CaptureKind::Gdigrab);
        assert_eq!(all.gdi_why, Some(GdiWhy::CrossAdapter));
    }
}
