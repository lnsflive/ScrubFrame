use std::{
    collections::{BTreeSet, VecDeque},
    io::{self, BufRead, Read},
};

// FFmpeg writes this gray frame size to stdout and a score and PTS to stderr.
pub const WIDTH: usize = 64;
pub const HEIGHT: usize = 36;
const BEFORE: usize = 3;
const AFTER: usize = 5;
const MIN_STRUCTURE_CHANGE: f32 = 0.58;

pub struct SceneFrame {
    pub pts: i64,
    pub score: f64,
}

pub struct ScanLog {
    pub frames: Vec<SceneFrame>,
    pub errors: String,
}

pub fn read_scene_log(mut reader: impl BufRead) -> io::Result<ScanLog> {
    let mut log = ScanLog {
        frames: Vec::new(),
        errors: String::new(),
    };
    let mut pts = None;
    let mut bytes = Vec::new();
    while reader.read_until(b'\n', &mut bytes)? > 0 {
        let line = String::from_utf8_lossy(&bytes);
        if line.starts_with("frame:") {
            pts = line
                .split_once("pts:")
                .and_then(|(_, rest)| rest.split_whitespace().next())
                .and_then(|number| number.parse::<i64>().ok());
        } else if let Some(score) = line.strip_prefix("lavfi.scene_score=") {
            if let (Some(pts), Ok(score)) = (pts.take(), score.trim().parse()) {
                log.frames.push(SceneFrame { pts, score });
            }
        } else if log.errors.len() < 1_000 {
            log.errors
                .extend(line.chars().take(1_000 - log.errors.len()));
        }
        bytes.clear();
    }
    Ok(log)
}

fn edge_pattern(frame: &[u8; WIDTH * HEIGHT]) -> Option<Vec<f32>> {
    let mut edges = Vec::with_capacity((WIDTH - 1) * (HEIGHT - 1));
    for row in frame.windows(WIDTH * 2).step_by(WIDTH) {
        for x in 0..WIDTH - 1 {
            let horizontal = row[x].abs_diff(row[x + 1]);
            let vertical = row[x].abs_diff(row[x + WIDTH]);
            edges.push(f32::from(horizontal) + f32::from(vertical));
        }
    }
    let mean = edges.iter().sum::<f32>() / edges.len() as f32;
    let energy = edges.iter_mut().fold(0.0, |sum, edge| {
        *edge -= mean;
        sum + *edge * *edge
    });
    if energy <= f32::EPSILON {
        return None;
    }
    let norm = energy.sqrt();
    for edge in &mut edges {
        *edge /= norm;
    }
    Some(edges)
}

fn structure_change(window: &VecDeque<Option<Vec<f32>>>) -> f32 {
    // Nearby frames from the same shot can recover the same outlines after a flash.
    // Mean-centering and normalizing edges reduce the influence of brightness changes.
    let mut closest = 1.0_f32;
    for before in window.iter().take(BEFORE).flatten() {
        for after in window.iter().skip(BEFORE).flatten() {
            let similarity = before.iter().zip(after).map(|(a, b)| a * b).sum::<f32>();
            closest = closest.min(1.0 - similarity);
        }
    }
    closest
}

pub fn read_structure_changes(
    mut reader: impl Read,
    ignore_lighting: bool,
) -> io::Result<Vec<f32>> {
    let mut frame = [0; WIDTH * HEIGHT];
    let mut window = VecDeque::with_capacity(BEFORE + AFTER);
    let mut changes = vec![1.0; BEFORE];
    let mut count = 0;
    // Reading a byte first distinguishes ordinary EOF from a partial raw frame.
    while reader.read(&mut frame[..1])? > 0 {
        reader.read_exact(&mut frame[1..])?;
        count += 1;
        if ignore_lighting {
            window.push_back(edge_pattern(&frame));
            if window.len() == BEFORE + AFTER {
                changes.push(structure_change(&window));
                window.pop_front();
            }
        }
    }
    changes.resize(count, 1.0);
    Ok(changes)
}

pub fn select_cuts(
    frames: &[SceneFrame],
    changes: &[f32],
    threshold: f64,
    min_gap_us: i64,
    ignore_before_us: i64,
) -> Vec<f64> {
    let mut candidates: Vec<_> = frames
        .iter()
        .zip(changes)
        .filter(|(frame, change)| {
            frame.pts > 0
                && frame.pts >= ignore_before_us
                && frame.score >= threshold
                && **change >= MIN_STRUCTURE_CHANGE
        })
        .map(|(frame, change)| {
            let rank = frame.score * (0.25 + 0.75 * f64::from(*change));
            (frame.pts, rank)
        })
        .collect();
    candidates.sort_by(|left, right| right.1.total_cmp(&left.1).then(left.0.cmp(&right.0)));

    // Prefer the stronger boundary when more than one candidate falls inside the gap.
    let mut cuts = BTreeSet::new();
    for (pts, _) in candidates {
        let too_close = min_gap_us > 0
            && cuts
                .range(
                    pts.saturating_sub(min_gap_us).saturating_add(1)
                        ..pts.saturating_add(min_gap_us),
                )
                .next()
                .is_some();
        if !too_close {
            cuts.insert(pts);
        }
    }
    cuts.into_iter()
        .map(|pts| pts as f64 / 1_000_000.0)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn includes_a_cut_at_the_scan_start_and_omits_frame_zero() {
        let frames = [
            SceneFrame { pts: 0, score: 1.0 },
            SceneFrame {
                pts: 9_000_000,
                score: 1.0,
            },
            SceneFrame {
                pts: 10_000_000,
                score: 1.0,
            },
        ];
        assert_eq!(select_cuts(&frames, &[1.0; 3], 0.13, 0, 10_000_000), [10.0]);
        assert_eq!(select_cuts(&frames, &[1.0; 3], 0.13, 0, 0), [9.0, 10.0]);
    }

    #[test]
    fn keeps_exact_pts_and_prefers_the_stronger_nearby_camera_cut() {
        let log = concat!(
            "frame:0   pts:1710042   pts_time:1.71004\n",
            "lavfi.scene_score=1.0\n",
            "frame:1   pts:44000000  pts_time:44\n",
            "lavfi.scene_score=0.35\n",
            "frame:2   pts:46254542  pts_time:46.2545\n",
            "lavfi.scene_score=0.483\n",
            "frame:3   pts:46421375  pts_time:46.4214\n",
            "lavfi.scene_score=0.472\n",
            "frame:4   pts:71029292  pts_time:71.0293\n",
            "lavfi.scene_score=0.139\n",
        );
        let frames = read_scene_log(log.as_bytes()).unwrap().frames;
        let changes = [1.0, 0.34, 0.63, 0.77, 0.82];
        assert_eq!(
            select_cuts(&frames, &changes, 0.13, 300_000, 1_711_000),
            [46.421375, 71.029292],
        );
        assert_eq!(
            select_cuts(&frames, &[1.0; 5], 0.13, 0, 1_711_000),
            [44.0, 46.254542, 46.421375, 71.029292],
        );
    }

    #[test]
    fn distinguishes_a_lighting_flash_from_a_persistent_change_in_edges() {
        fn make_frame(horizontal: bool, bright: bool) -> [u8; WIDTH * HEIGHT] {
            std::array::from_fn(|index| {
                let (x, y) = (index % WIDTH, index / WIDTH);
                let region = if horizontal { y / 9 } else { x / 16 };
                20 + (region % 2) as u8 * 50 + if bright { 90 } else { 0 }
            })
        }
        let a = make_frame(true, false);
        let flash = make_frame(true, true);
        let b = make_frame(false, false);
        let mut frames = Vec::new();
        for frame in [&a, &a, &a, &flash, &a, &a, &a, &a, &b, &b, &b, &b, &b] {
            frames.extend_from_slice(frame);
        }
        let scores = read_structure_changes(frames.as_slice(), true).unwrap();
        assert_eq!(scores.len(), 13);
        assert!(scores[3] < MIN_STRUCTURE_CHANGE);
        assert!(scores[8] >= MIN_STRUCTURE_CHANGE);
    }
}
