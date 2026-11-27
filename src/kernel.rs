//! extism's kernel memory, kept by the host: the blocks the Core allocates,
//! the call's input, and where its output or error is. Offsets index this
//! heap, not the Core's own linear memory; 0 is no block. The heap lives for
//! one call, as extism's does.
use std::collections::HashMap;

pub struct Kernel {
    /// Every block, one after another; byte 0 is never handed out.
    heap: Vec<u8>,
    /// Each live block's length, by its offset.
    lengths: HashMap<u64, u64>,
    pub input: Vec<u8>,
    pub output: Option<(u64, u64)>,
    pub error: u64,
}

/// A load or store outside every block: the Core traps.
#[derive(Debug, PartialEq)]
pub struct OutOfBounds(pub u64);

impl Kernel {
    /// A heap for one call with `input`.
    pub fn new(input: &[u8]) -> Kernel {
        Kernel {
            heap: vec![0],
            lengths: HashMap::new(),
            input: input.to_vec(),
            output: None,
            error: 0,
        }
    }

    pub fn alloc(&mut self, n: u64) -> u64 {
        let off = self.heap.len() as u64;
        self.heap.resize(self.heap.len() + n as usize, 0);
        self.lengths.insert(off, n);
        off
    }

    pub fn alloc_bytes(&mut self, b: &[u8]) -> u64 {
        let off = self.heap.len() as u64;
        self.heap.extend_from_slice(b);
        self.lengths.insert(off, b.len() as u64);
        off
    }

    /// Frees a block; its bytes stay until the call ends.
    pub fn free(&mut self, off: u64) {
        self.lengths.remove(&off);
    }

    /// The length of the block at `off`, 0 when no block starts there.
    pub fn length(&self, off: u64) -> u64 {
        self.lengths.get(&off).copied().unwrap_or(0)
    }

    fn bytes(&mut self, off: u64, n: u64) -> Result<&mut [u8], OutOfBounds> {
        let end = off.checked_add(n).ok_or(OutOfBounds(off))?;
        if off == 0 || end > self.heap.len() as u64 {
            return Err(OutOfBounds(off));
        }
        Ok(&mut self.heap[off as usize..end as usize])
    }

    pub fn load_u8(&mut self, off: u64) -> Result<u8, OutOfBounds> {
        Ok(self.bytes(off, 1)?[0])
    }

    pub fn load_u64(&mut self, off: u64) -> Result<u64, OutOfBounds> {
        let b = self.bytes(off, 8)?;
        Ok(u64::from_le_bytes(b.try_into().expect("8 bytes")))
    }

    pub fn store_u8(&mut self, off: u64, v: u8) -> Result<(), OutOfBounds> {
        self.bytes(off, 1)?[0] = v;
        Ok(())
    }

    pub fn store_u64(&mut self, off: u64, v: u64) -> Result<(), OutOfBounds> {
        self.bytes(off, 8)?.copy_from_slice(&v.to_le_bytes());
        Ok(())
    }

    pub fn input_load_u8(&self, off: u64) -> Result<u8, OutOfBounds> {
        self.input
            .get(off as usize)
            .copied()
            .ok_or(OutOfBounds(off))
    }

    /// Eight bytes of the input from `off`; past its end, zeros, as the
    /// extism kernel answers the last partial word.
    pub fn input_load_u64(&self, off: u64) -> Result<u64, OutOfBounds> {
        let o = off as usize;
        if o >= self.input.len() {
            return Err(OutOfBounds(off));
        }
        let mut b = [0u8; 8];
        let end = (o + 8).min(self.input.len());
        b[..end - o].copy_from_slice(&self.input[o..end]);
        Ok(u64::from_le_bytes(b))
    }

    /// The whole block at `off`.
    pub fn block(&mut self, off: u64) -> Result<Vec<u8>, OutOfBounds> {
        let n = self.length(off);
        Ok(self.bytes(off, n)?.to_vec())
    }

    /// The bytes the Core set as its output, if it set any.
    pub fn output(&mut self) -> Result<Vec<u8>, OutOfBounds> {
        match self.output {
            Some((_, 0)) | None => Ok(Vec::new()),
            Some((off, n)) => Ok(self.bytes(off, n)?.to_vec()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_hold_what_is_stored_and_know_their_length() {
        let mut k = Kernel::new(b"");
        let a = k.alloc(16);
        let b = k.alloc_bytes(b"hello");
        assert_ne!(a, 0);
        assert_eq!(k.length(a), 16);
        assert_eq!(k.length(b), 5);
        assert_eq!(k.length(a + 1), 0);
        k.store_u64(a + 8, 0x0102030405060708).unwrap();
        k.store_u8(a, 7).unwrap();
        assert_eq!(k.load_u64(a + 8), Ok(0x0102030405060708));
        assert_eq!(k.load_u8(a), Ok(7));
        assert_eq!(k.block(b).unwrap(), b"hello");
        k.free(b);
        assert_eq!(k.length(b), 0);
    }

    #[test]
    fn outside_every_block_is_refused() {
        let mut k = Kernel::new(b"");
        let a = k.alloc(4);
        assert_eq!(k.load_u64(a), Err(OutOfBounds(a)));
        assert_eq!(k.load_u8(0), Err(OutOfBounds(0)));
        assert_eq!(k.store_u8(a + 4, 1), Err(OutOfBounds(a + 4)));
        assert_eq!(k.load_u64(u64::MAX), Err(OutOfBounds(u64::MAX)));
    }

    #[test]
    fn input_is_read_by_byte_and_by_word() {
        let k = Kernel::new(b"0123456789");
        assert_eq!(k.input_load_u8(9), Ok(b'9'));
        assert_eq!(k.input_load_u8(10), Err(OutOfBounds(10)));
        assert_eq!(k.input_load_u64(0), Ok(u64::from_le_bytes(*b"01234567")));
        assert_eq!(
            k.input_load_u64(8),
            Ok(u64::from_le_bytes(*b"89\0\0\0\0\0\0"))
        );
    }

    #[test]
    fn output_is_the_span_the_core_set() {
        let mut k = Kernel::new(b"");
        assert_eq!(k.output().unwrap(), b"");
        let o = k.alloc_bytes(b"{\"a\":1}");
        k.output = Some((o, 7));
        assert_eq!(k.output().unwrap(), b"{\"a\":1}");
    }
}
