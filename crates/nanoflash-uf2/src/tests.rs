//! Tests of the encoder, with a second implementation (`uf2-decode`).

use alloc::vec::Vec;
use std::collections::HashMap;

use crate::{BLOCK_SIZE, Segment, Uf2Error, encode};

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
