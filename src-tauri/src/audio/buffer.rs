use std::collections::VecDeque;

/// Fixed-capacity rolling buffer of mono samples providing pre-roll audio.
pub struct RollingBuffer {
    max_samples: usize,
    sample_rate: u32,
    chunks: VecDeque<Vec<f32>>,
    len: usize,
}

impl RollingBuffer {
    pub fn new(sample_rate: u32, max_duration_ms: u32) -> Self {
        Self {
            max_samples: (sample_rate as usize * max_duration_ms as usize) / 1000,
            sample_rate,
            chunks: VecDeque::new(),
            len: 0,
        }
    }

    pub fn push(&mut self, samples: &[f32]) {
        if samples.is_empty() {
            return;
        }
        self.len += samples.len();
        self.chunks.push_back(samples.to_vec());

        while self.len > self.max_samples {
            match self.chunks.pop_front() {
                Some(front) => self.len = self.len.saturating_sub(front.len()),
                None => break,
            }
        }
    }

    #[allow(dead_code)]
    pub fn len_ms(&self) -> u32 {
        ((self.len as f64 / self.sample_rate.max(1) as f64) * 1000.0) as u32
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[allow(dead_code)]
    pub fn snapshot(&self) -> Vec<f32> {
        let mut out = Vec::with_capacity(self.len);
        for chunk in &self.chunks {
            out.extend_from_slice(chunk);
        }
        out
    }

    #[allow(dead_code)]
    pub fn clear(&mut self) {
        self.chunks.clear();
        self.len = 0;
    }
}
