//! The ES8311 codec's control port on I2C: a register address, then registers written or read
//! from it on. Only the DAC volume (register 0x32) changes what is heard here.

const DAC_VOLUME: usize = 0x32;

pub struct Es8311 {
    registers: [u8; 256],
}

impl Es8311 {
    pub fn new() -> Es8311 {
        Es8311 {
            registers: [0; 256],
        }
    }

    /// One I2C transaction: `write` (the register address first), then `read_len` bytes read.
    pub fn transfer(&mut self, write: &[u8], read_len: usize) -> Vec<u8> {
        let Some((&at, values)) = write.split_first() else {
            return vec![0; read_len];
        };
        for (i, &value) in values.iter().enumerate() {
            self.registers[(at as usize + i) % 256] = value;
        }
        (0..read_len)
            .map(|i| self.registers[(at as usize + i) % 256])
            .collect()
    }

    /// The DAC's gain, linear: 0xBF is 0 dB, each step 0.5 dB down, 0 silent.
    pub fn gain(&self) -> f32 {
        match self.registers[DAC_VOLUME] {
            0 => 0.0,
            step => 10f32.powf((step as f32 - 191.0) / 40.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_volume_register_sets_the_gain() {
        let mut codec = Es8311::new();
        codec.transfer(&[0x32, 0xBF], 0);
        assert!((codec.gain() - 1.0).abs() < 1e-6);
        codec.transfer(&[0x32, 0xBF - 12], 0);
        assert!((codec.gain() - 0.5012).abs() < 1e-3, "6 dB down");
        assert_eq!(codec.transfer(&[0x32], 1), [0xBF - 12]);
    }
}
