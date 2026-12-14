use std::fmt;

const HEADER_SIZE: usize = 0x114;
const RECORD_SIZE: usize = 0x60;
const COLLISION_ROW_WIDTH: usize = 5;

/// A checked, borrowed view of the DT1 collision descriptors in file order.
#[derive(Debug)]
pub struct Dt1CollisionTable<'a> {
    records: &'a [[u8; RECORD_SIZE]],
}

impl<'a> Dt1CollisionTable<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, &'static str> {
        let header = bytes.get(..HEADER_SIZE).ok_or("truncated DT1 header")?;
        if i32::from_le_bytes(word(header, 0)) != 7
            || u32::from_le_bytes(word(header, 4)) & 0x2 == 0
        {
            return Err("unsupported DT1 version or header flags");
        }
        let count = usize::try_from(i32::from_le_bytes(word(header, 0x10c)))
            .map_err(|_| "negative DT1 record count")?;
        let offset = usize::try_from(i32::from_le_bytes(word(header, 0x110)))
            .ok()
            .filter(|&offset| offset >= HEADER_SIZE)
            .ok_or("invalid DT1 record table offset")?;
        let end = count
            .checked_mul(RECORD_SIZE)
            .and_then(|len| offset.checked_add(len))
            .ok_or("DT1 record table extent overflows")?;
        let records = bytes.get(offset..end).ok_or("truncated DT1 record table")?;
        Ok(Self {
            records: records.as_chunks().0,
        })
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub(super) fn get(&self, index: usize) -> Option<Dt1CollisionRecord> {
        self.iter().nth(index)
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = Dt1CollisionRecord> + '_ {
        (0..self.len()).map(|index| Dt1CollisionRecord::from_record(index, &self.records[index]))
    }
}

#[derive(Debug)]
pub struct Dt1CollisionRecord {
    /// Physical record ordinal in the DT1 descriptor table.
    pub index: usize,
    /// Raw tile-library flags from the on-disk descriptor.
    pub flags: u16,
    pub orientation: i32,
    pub main: i32,
    pub sub: i32,
    /// Frame index or rarity, depending on how the descriptor is used.
    pub rarity: i32,
    /// Raw subtile masks in top-down row-major order.
    pub collision: [u8; COLLISION_ROW_WIDTH * COLLISION_ROW_WIDTH],
}

impl Dt1CollisionRecord {
    pub fn parse(bytes: &[u8], index: usize) -> Result<Self, &'static str> {
        Dt1CollisionTable::parse(bytes)?
            .get(index)
            .ok_or("DT1 record index out of range")
    }

    fn from_record(index: usize, record: &[u8; RECORD_SIZE]) -> Self {
        let mut collision = [0; COLLISION_ROW_WIDTH * COLLISION_ROW_WIDTH];
        let stored_collision = &record[0x28..0x28 + collision.len()];
        // Rows are stored bottom first. Columns keep their original order.
        for (output, input) in collision
            .chunks_exact_mut(COLLISION_ROW_WIDTH)
            .zip(stored_collision.rchunks_exact(COLLISION_ROW_WIDTH))
        {
            output.copy_from_slice(input);
        }
        Self {
            index,
            flags: u16::from_le_bytes([record[0x06], record[0x07]]),
            orientation: i32::from_le_bytes(word(record, 0x14)),
            main: i32::from_le_bytes(word(record, 0x18)),
            sub: i32::from_le_bytes(word(record, 0x1c)),
            rarity: i32::from_le_bytes(word(record, 0x20)),
            collision,
        }
    }
}

impl fmt::Display for Dt1CollisionRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "record={}\torientation={}\tmain={}\tsub={}\trarity={}\tcollision=",
            self.index, self.orientation, self.main, self.sub, self.rarity
        )?;
        for (index, row) in self.collision.chunks_exact(COLLISION_ROW_WIDTH).enumerate() {
            if index != 0 {
                f.write_str("/")?;
            }
            for byte in row {
                write!(f, "{byte:02x}")?;
            }
        }
        Ok(())
    }
}

fn word(bytes: &[u8], offset: usize) -> [u8; 4] {
    bytes[offset..offset + 4]
        .try_into()
        .expect("DT1 field lies within a checked header or record")
}

#[cfg(test)]
mod tests {
    use super::{Dt1CollisionRecord, Dt1CollisionTable, HEADER_SIZE, RECORD_SIZE};

    #[test]
    fn reads_dt1_collision_record_with_checked_table_extent() {
        let mut bytes = vec![0; 0x1e1];
        bytes[0..8].copy_from_slice(&[7, 0, 0, 0, 2, 0, 0, 0]);
        bytes[0x10c..0x114].copy_from_slice(&[2, 0, 0, 0, 0x20, 1, 0, 0]);
        bytes[0x194..0x1a4]
            .copy_from_slice(&[11, 0, 0, 0, 7, 0, 0, 0, 4, 0, 0, 0, 0xf7, 0xff, 0xff, 0xff]);
        bytes[0x1a8..0x1c1]
            .copy_from_slice(&std::array::from_fn::<_, 25, _>(|index| index as u8 + 1));
        assert_eq!(
            Dt1CollisionRecord::parse(&bytes, 1).unwrap().to_string(),
            concat!(
                "record=1\torientation=11\tmain=7\tsub=4\trarity=-9\t",
                "collision=1516171819/1011121314/0b0c0d0e0f/060708090a/0102030405"
            )
        );
        assert_eq!(
            Dt1CollisionRecord::parse(&bytes, 2).unwrap_err(),
            "DT1 record index out of range"
        );
        assert_eq!(
            Dt1CollisionRecord::parse(&bytes[..0x1df], 0).unwrap_err(),
            "truncated DT1 record table"
        );
        for (version, flags) in [(8, 2), (7, 4)] {
            bytes[0] = version;
            bytes[4] = flags;
            assert_eq!(
                Dt1CollisionRecord::parse(&bytes, 0).unwrap_err(),
                "unsupported DT1 version or header flags"
            );
        }
    }

    #[test]
    fn borrows_descriptors_in_file_order_and_preserves_exact_keys_and_masks() {
        let keys: [(i32, i32, i32); 3] = [
            (i32::MIN + 1, -257, i32::MAX),
            (1, 255, 255),
            (i32::MIN + 1, -257, i32::MAX),
        ];
        let mut bytes = [0; HEADER_SIZE + 3 * RECORD_SIZE + 1];
        bytes[0..8].copy_from_slice(&[7, 0, 0, 0, 6, 0, 0, 0]);
        bytes[0x10c..0x114].copy_from_slice(&[3, 0, 0, 0, 0x14, 1, 0, 0]);
        let masks = [0x80, 0x40, 0x20, 0xfe, 0xff];
        let traits = [(0x8101_u16, -9_i32), (0x1234, i32::MAX), (0x0100, i32::MIN)];
        for (index, (orientation, main, sub)) in keys.into_iter().enumerate() {
            let start = HEADER_SIZE + index * RECORD_SIZE;
            let (flags, rarity) = traits[index];
            bytes[start + 0x06..start + 0x08].copy_from_slice(&flags.to_le_bytes());
            bytes[start + 0x14..start + 0x18].copy_from_slice(&orientation.to_le_bytes());
            bytes[start + 0x18..start + 0x1c].copy_from_slice(&main.to_le_bytes());
            bytes[start + 0x1c..start + 0x20].copy_from_slice(&sub.to_le_bytes());
            bytes[start + 0x20..start + 0x24].copy_from_slice(&rarity.to_le_bytes());
            let row = start + 0x28 + index * masks.len();
            bytes[row..row + masks.len()].copy_from_slice(&masks);
        }
        let table = Dt1CollisionTable::parse(&bytes).unwrap();
        assert_eq!(table.len(), keys.len());
        assert_eq!(table.iter().len(), keys.len());

        for (index, (record, key)) in table.iter().zip(keys).enumerate() {
            let mut expected = [0; 25];
            let row = (4 - index) * masks.len();
            expected[row..row + masks.len()].copy_from_slice(&masks);
            assert_eq!(record.index, index);
            assert_eq!((record.orientation, record.main, record.sub), key);
            assert_eq!((record.flags, record.rarity), traits[index]);
            assert_eq!(record.collision, expected);
            let indexed = table.get(index).unwrap();
            assert_eq!(indexed.index, index);
            assert_eq!((indexed.flags, indexed.rarity), traits[index]);
            assert_eq!(indexed.collision, expected);
        }
        assert!(table.get(usize::MAX).is_none());
    }

    #[test]
    fn accepts_an_empty_descriptor_table_at_end_of_file() {
        let mut bytes = [0; HEADER_SIZE];
        bytes[0..8].copy_from_slice(&[7, 0, 0, 0, 2, 0, 0, 0]);
        bytes[0x110..0x114].copy_from_slice(&[0x14, 1, 0, 0]);
        let table = Dt1CollisionTable::parse(&bytes).unwrap();
        assert_eq!(table.len(), 0);
        assert!(table.get(0).is_none());
        assert!(table.iter().next().is_none());
    }

    #[test]
    fn rejects_an_invalid_descriptor_table_before_serving_any_record() {
        let mut bytes = [0; HEADER_SIZE];
        assert_eq!(
            Dt1CollisionTable::parse(&bytes[..HEADER_SIZE - 1]).unwrap_err(),
            "truncated DT1 header"
        );
        bytes[0..8].copy_from_slice(&[7, 0, 0, 0, 2, 0, 0, 0]);
        let huge_count_error = if usize::BITS == 32 {
            "DT1 record table extent overflows"
        } else {
            "truncated DT1 record table"
        };
        for (count, offset, error) in [
            (-1, HEADER_SIZE as i32, "negative DT1 record count"),
            (0, -1, "invalid DT1 record table offset"),
            (0, HEADER_SIZE as i32 - 1, "invalid DT1 record table offset"),
            (0, HEADER_SIZE as i32 + 1, "truncated DT1 record table"),
            (i32::MAX, HEADER_SIZE as i32, huge_count_error),
        ] {
            bytes[0x10c..0x110].copy_from_slice(&count.to_le_bytes());
            bytes[0x110..0x114].copy_from_slice(&offset.to_le_bytes());
            assert_eq!(Dt1CollisionTable::parse(&bytes).unwrap_err(), error);
        }
    }
}
