use crate::{now_ms, ProgressSnapshot, Stage};
 
/// Gerçek sayımlardan ilerleme türetir. Eksik veri için 0/sahte yüzde üretmez.
pub fn recompute_progress(snap: &mut ProgressSnapshot) {
    for sp in &mut snap.stages {
        if sp.total_units > 0 && sp.done_units > sp.total_units {
            sp.done_units = sp.total_units;
        }
        if sp.sub_total > 0 && sp.sub_done > sp.sub_total {
            sp.sub_done = sp.sub_total;
        }
    }
    snap.processed_ms = snap.processed_ms.min(snap.total_ms);
    snap.mixed_ms = snap.mixed_ms.min(snap.total_ms);
    snap.updated_at = now_ms();
}
 
pub fn percent(done: i64, total: i64) -> Option<f64> {
    if total <= 0 {
        None
    } else {
        Some((done as f64 / total as f64 * 100.0).clamp(0.0, 100.0))
    }
}
 
pub fn stage_label(stage: Stage) -> &'static str {
    match stage {
        Stage::MediaProbe => "Medya analizi",
        Stage::Separate => "Ses ayrıştırma",
        Stage::Asr => "Konuşma tanıma",
        Stage::Diarize => "Konuşmacı tespiti",
        Stage::Context => "Bağlam analizi",
        Stage::Translate => "Türkçe çeviri",
        Stage::Qc => "Kalite kontrolü",
        Stage::Tts => "Ses üretimi",
        Stage::Enhance => "Ses iyileştirme",
        Stage::VideoGen => "Video üretimi",
        Stage::SyncMix => "Senkronizasyon",
        Stage::Mux => "Video oluşturma",
    }
}
 
#[cfg(test)]
mod tests {
    use super::*;
    use crate::ProjectId;
 
    #[test]
    fn progress_never_exceeds_total() {
        let mut snap = ProgressSnapshot::empty(ProjectId::new(), 1000);
        snap.stages[0].done_units = 7;
        snap.stages[0].total_units = 5;
        snap.processed_ms = 2000;
        recompute_progress(&mut snap);
        assert_eq!(snap.stages[0].done_units, 5);
        assert_eq!(snap.processed_ms, 1000);
    }
 
    #[test]
    fn unknown_total_gives_no_percentage() {
        assert_eq!(percent(3, 0), None);
        assert_eq!(percent(1, 4), Some(25.0));
    }
}
 
