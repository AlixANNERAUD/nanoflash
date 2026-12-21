//! Tests of the encoder and the decoder, with a second implementation (`uf2-decode`) and
//! generated inputs.

use alloc::vec::Vec;
use std::collections::HashMap;

use proptest::prelude::*;

use crate::{
    BLOCK_SIZE, DecodedSegment, PAYLOAD_SIZE, Segment, Uf2Error, decode, encode, families, is_uf2,
};

const FAMILY: u32 = 0xe48b_ff56;

fn bytes(length: usize, seed: u8) -> Vec<u8> {
    (0..length)
        .map(|index| seed.wrapping_add(u8::try_from(index % 251).unwrap_or(0)))
        .collect()
}

fn word(file: &[u8], block: usize, offset: usize) -> u32 {
    let start = block * BLOCK_SIZE + offset;
    u32::from_le_bytes(file[start..start + 4].try_into().unwrap())
}

#[test]
fn the_header_of_a_block_follows_the_specification() {
    let data = bytes(300, 1);
    let file = encode(
        &[Segment {
            address: 0x1000_0000,
            data: &data,
        }],
        FAMILY,
    )
    .unwrap();
    assert_eq!(file.len(), 2 * BLOCK_SIZE);
    for block in 0..2 {
        assert_eq!(word(&file, block, 0), 0x0A32_4655);
        assert_eq!(word(&file, block, 4), 0x9E5D_5157);
        assert_eq!(word(&file, block, 8), 0x0000_2000);
        assert_eq!(word(&file, block, 16), 256);
        assert_eq!(word(&file, block, 20), block as u32);
        assert_eq!(word(&file, block, 24), 2);
        assert_eq!(word(&file, block, 28), FAMILY);
        assert_eq!(word(&file, block, 508), 0x0AB1_6F30);
    }
    assert_eq!(word(&file, 0, 12), 0x1000_0000);
    assert_eq!(word(&file, 1, 12), 0x1000_0100);
    // The data, the padding of the last page with 0xFF, then zeros up to the final magic number.
    assert_eq!(&file[32..32 + 256], &data[..256]);
    let second = &file[BLOCK_SIZE + 32..BLOCK_SIZE + 32 + 256];
    assert_eq!(&second[..44], &data[256..]);
    assert!(second[44..].iter().all(|byte| *byte == 0xFF));
    assert!(
        file[BLOCK_SIZE + 32 + 256..2 * BLOCK_SIZE - 4]
            .iter()
            .all(|byte| *byte == 0)
    );
    assert!(is_uf2(&file));
    assert!(!is_uf2(&file[..BLOCK_SIZE - 1]));
    assert!(!is_uf2(&data));
}

#[test]
fn the_second_implementation_reads_what_is_written() {
    let first = bytes(1000, 3);
    let second = bytes(256, 9);
    let file = encode(
        &[
            Segment {
                address: 0x2000,
                data: &first,
            },
            Segment {
                address: 0x4000,
                data: &second,
            },
        ],
        0x68ed_2b88,
    )
    .unwrap();
    let (flat, families) = uf2_decode::convert_from_uf2(&file).unwrap();
    assert_eq!(families, HashMap::from([(0x68ed_2b88, 0x2000)]));
    // The first segment is padded to 1024 bytes with 0xFF, then zeros fill the gap to 0x4000.
    let mut expected = first.clone();
    expected.resize(1024, 0xFF);
    expected.resize(0x2000, 0);
    expected.extend_from_slice(&second);
    assert_eq!(flat, expected);
}

#[test]
fn a_decoded_file_gives_the_segments_back() {
    let first = bytes(1000, 3);
    let second = bytes(256, 9);
    let file = encode(
        &[
            Segment {
                address: 0x2000,
                data: &first,
            },
            Segment {
                address: 0x4000,
                data: &second,
            },
        ],
        FAMILY,
    )
    .unwrap();
    let decoded = decode(&file, None).unwrap();
    assert_eq!(decoded.family, Some(FAMILY));
    let mut padded = first.clone();
    padded.resize(1024, 0xFF);
    assert_eq!(
        decoded.segments,
        [
            DecodedSegment {
                address: 0x2000,
                data: padded
            },
            DecodedSegment {
                address: 0x4000,
                data: second
            },
        ]
    );
    assert_eq!(decode(&file, Some(FAMILY)).unwrap(), decoded);
}

#[test]
fn blocks_that_follow_each_other_make_one_segment() {
    let first = bytes(256, 1);
    let second = bytes(256, 2);
    let file = encode(
        &[
            Segment {
                address: 0x100,
                data: &first,
            },
            Segment {
                address: 0x200,
                data: &second,
            },
        ],
        FAMILY,
    )
    .unwrap();
    let decoded = decode(&file, None).unwrap();
    assert_eq!(decoded.segments.len(), 1);
    assert_eq!(decoded.segments[0].address, 0x100);
    assert_eq!(decoded.segments[0].data.len(), 512);
}

#[test]
fn the_encoder_refuses_what_a_block_cannot_carry() {
    let data = bytes(10, 0);
    let segment = |address| Segment {
        address,
        data: &data,
    };
    assert_eq!(encode(&[], FAMILY), Err(Uf2Error::Empty));
    assert_eq!(
        encode(
            &[Segment {
                address: 0,
                data: &[]
            }],
            FAMILY
        ),
        Err(Uf2Error::Empty)
    );
    assert_eq!(
        encode(&[segment(0x80)], FAMILY),
        Err(Uf2Error::MisalignedSegment { address: 0x80 })
    );
    assert_eq!(
        encode(&[segment(0xFFFF_FF00), segment(0x1_0000_0000)], FAMILY),
        Err(Uf2Error::OutsideAddressSpace { end: 0x1_0000_0100 })
    );
    // The last block ends at 4 GiB: it fits.
    assert!(encode(&[segment(0xFFFF_FF00)], FAMILY).is_ok());
    assert_eq!(
        encode(&[segment(0x200), segment(0x100)], FAMILY),
        Err(Uf2Error::OverlappingSegments {
            address: 0x100,
            previous_end: 0x300
        })
    );
    assert_eq!(
        encode(&[segment(0x100), segment(0x100)], FAMILY),
        Err(Uf2Error::OverlappingSegments {
            address: 0x100,
            previous_end: 0x200
        })
    );
}

/// A block with the given fields.
fn block(flags: u32, address: u32, length: u32, family: u32, fill: u8) -> Vec<u8> {
    let mut block = Vec::new();
    for word in [
        0x0A32_4655,
        0x9E5D_5157,
        flags,
        address,
        length,
        0,
        1,
        family,
    ] {
        block.extend_from_slice(&u32::to_le_bytes(word));
    }
    block.resize(BLOCK_SIZE - 4, fill);
    block.extend_from_slice(&0x0AB1_6F30u32.to_le_bytes());
    block
}

#[test]
fn the_decoder_reads_the_blocks_of_other_tools() {
    // A payload of 128 bytes, a block without a family and a comment block.
    let mut file = block(0x2000, 0x1000, 128, FAMILY, 0xAA);
    file.extend(block(0, 0x1080, 64, 0, 0xBB));
    file.extend(block(0x2001, 0x9000, 256, FAMILY, 0xCC));
    let decoded = decode(&file, Some(FAMILY)).unwrap();
    assert_eq!(decoded.family, Some(FAMILY));
    assert_eq!(decoded.segments.len(), 1);
    assert_eq!(decoded.segments[0].address, 0x1000);
    assert_eq!(decoded.segments[0].data.len(), 192);
    assert_eq!(decoded.segments[0].data[127], 0xAA);
    assert_eq!(decoded.segments[0].data[128], 0xBB);
}

#[test]
fn a_file_with_too_many_families_is_refused() {
    let mut file = Vec::new();
    for family in 0..=64u32 {
        file.extend(block(0x2000, family * 256, 256, family, 0x11));
    }
    assert_eq!(
        decode(&file, None),
        Err(Uf2Error::TooManyFamilies { limit: 64 })
    );
    // With a family chosen, the blocks of the others are skipped before they are counted.
    assert!(decode(&file, Some(3)).is_ok());
}

#[test]
fn the_decoder_skips_other_families_and_asks_for_one_when_unsure() {
    let mut file = block(0x2000, 0, 256, 1, 0x11);
    file.extend(block(0x2000, 0x1000, 256, 2, 0x22));
    assert_eq!(
        decode(&file, None),
        Err(Uf2Error::SeveralFamilies {
            families: alloc::vec![1, 2]
        })
    );
    let second = decode(&file, Some(2)).unwrap();
    assert_eq!(second.segments[0].address, 0x1000);
    assert_eq!(
        decode(&file, Some(3)),
        Err(Uf2Error::NoBlockForFamily {
            family: 3,
            found: alloc::vec![1, 2]
        })
    );
}

#[test]
fn the_decoder_skips_the_block_of_the_erratum_e10_of_the_rp2350() {
    // The block that picotool puts first: the family `absolute`, 0xEF bytes at 0x10ffff00, and
    // the extension tag that tells the boot ROM to ignore it.
    let mut file = block(0xa000, 0x10ff_ff00, 256, 0xe48b_ff57, 0xEF);
    file[32 + 256..32 + 260].copy_from_slice(&0x9957_e304u32.to_le_bytes());
    file.extend(block(0x2000, 0x1000_0000, 256, 0xe48b_ff58, 0x11));
    let decoded = decode(&file, None).unwrap();
    assert_eq!(decoded.family, Some(0xe48b_ff58));
    assert_eq!(decoded.segments[0].address, 0x1000_0000);
    assert_eq!(families(&file), [0xe48b_ff57, 0xe48b_ff58]);
    // Another extension tag keeps the block.
    file[32 + 256] = 0x08;
    assert!(matches!(
        decode(&file, None),
        Err(Uf2Error::SeveralFamilies { .. })
    ));
}

#[test]
fn the_decoder_refuses_a_file_that_is_not_a_uf2_image() {
    assert_eq!(
        decode(&[], None),
        Err(Uf2Error::InvalidLength { length: 0 })
    );
    assert_eq!(
        decode(&[0; 100], None),
        Err(Uf2Error::InvalidLength { length: 100 })
    );
    assert!(matches!(
        decode(&[0; BLOCK_SIZE], None),
        Err(Uf2Error::InvalidBlock { block: 0, .. })
    ));
    for (flags, length) in [(0x1000, 256), (0, 0), (0, 477)] {
        let file = block(flags, 0, length, 0, 0);
        assert!(
            matches!(
                decode(&file, None),
                Err(Uf2Error::InvalidBlock { block: 0, .. })
            ),
            "{flags:x} {length}"
        );
    }
    // Only comments: nothing to write.
    assert_eq!(decode(&block(1, 0, 256, 0, 0), None), Err(Uf2Error::Empty));
}

#[test]
fn overlapping_blocks_must_repeat_the_same_data() {
    let mut file = block(0x2000, 0x100, 256, FAMILY, 1);
    file.extend(block(0x2000, 0x100, 256, FAMILY, 1));
    let decoded = decode(&file, None).unwrap();
    assert_eq!(decoded.segments[0].data.len(), 256);
    let mut different = block(0x2000, 0x100, 256, FAMILY, 1);
    different.extend(block(0x2000, 0x100, 256, FAMILY, 2));
    assert_eq!(
        decode(&different, None),
        Err(Uf2Error::ConflictingBlocks { address: 0x100 })
    );
    let mut shifted = block(0x2000, 0x100, 256, FAMILY, 1);
    shifted.extend(block(0x2000, 0x180, 256, FAMILY, 1));
    assert_eq!(
        decode(&shifted, None),
        Err(Uf2Error::ConflictingBlocks { address: 0x180 })
    );
}

proptest! {
    #[test]
    fn a_decoded_file_is_what_was_encoded(
        lengths in proptest::collection::vec(1usize..1200, 1..5),
        gaps in proptest::collection::vec(0u64..8, 5),
        family in any::<u32>(),
    ) {
        let datas: Vec<Vec<u8>> = lengths
            .iter()
            .enumerate()
            .map(|(index, length)| bytes(*length, u8::try_from(index).unwrap_or(0)))
            .collect();
        let mut address = 0x1000u64;
        let mut segments = Vec::new();
        for (data, gap) in datas.iter().zip(&gaps) {
            segments.push(Segment { address, data });
            let end = (address + data.len() as u64).div_ceil(PAYLOAD_SIZE as u64) * PAYLOAD_SIZE as u64;
            address = end + gap * PAYLOAD_SIZE as u64;
        }
        let file = encode(&segments, family).unwrap();
        let decoded = decode(&file, Some(family)).unwrap();
        // Every byte comes back where it was; the padding is 0xFF.
        let mut flat: HashMap<u64, u8> = HashMap::new();
        for segment in &decoded.segments {
            for (index, byte) in segment.data.iter().enumerate() {
                flat.insert(segment.address + index as u64, *byte);
            }
        }
        for segment in &segments {
            for (index, byte) in segment.data.iter().enumerate() {
                prop_assert_eq!(flat.get(&(segment.address + index as u64)), Some(byte));
            }
        }
        prop_assert_eq!(decoded.family, Some(family));
    }

    #[test]
    fn the_decoder_never_panics(input in proptest::collection::vec(any::<u8>(), 0..2048)) {
        let _ = decode(&input, None);
        let _ = decode(&input, Some(FAMILY));
        let _ = is_uf2(&input);
    }

    #[test]
    fn the_decoder_never_panics_on_blocks_with_valid_magic(
        fields in proptest::collection::vec((any::<u32>(), any::<u32>(), any::<u32>(), any::<u32>()), 1..6)
    ) {
        let mut file = Vec::new();
        for (flags, address, length, family) in fields {
            file.extend(block(flags, address, length, family, 0x5A));
        }
        let _ = decode(&file, None);
        let _ = decode(&file, Some(FAMILY));
    }
}
