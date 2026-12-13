use super::*;
use nanoflash_backend::backend::Region;

#[test]
fn the_plan_needs_a_connection() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let backend = DfuBackend::new(
        simulator.device(),
        &mut provider,
        None,
        DfuOptions::default(),
    )
    .unwrap();
    assert!(matches!(
        backend.check_plan(None, &[], &[]),
        Err(Error::NotConnected {
            protocol: Protocol::Dfu
        })
    ));
}

#[test]
fn the_plan_of_a_dfuse_device_follows_the_pages() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let backend = connected(&simulator, &mut provider);
    let data = [0u8; 0x100];
    let ok =
        |erases: &[Region], segments: &[Segment<'_>]| backend.check_plan(None, erases, segments);
    // An image on a page, one on the page of 64 KiB, and an erase of the three pages of 128 KiB.
    assert!(
        ok(
            &[],
            &[segment("a", 0, &data), segment("b", 0x1_0000, &data)]
        )
        .is_ok()
    );
    assert!(
        ok(
            &[Region {
                offset: 0x2_0000,
                size: 0x6_0000
            }],
            &[]
        )
        .is_ok()
    );
    // An image inside a page.
    match ok(&[], &[segment("a", 0x100, &data)]) {
        Err(Error::MisalignedImage {
            offset, required, ..
        }) => assert_eq!((offset, required), (0x100, 0x4000)),
        other => panic!("{other:?}"),
    }
    // An erase that stops inside a page.
    match ok(
        &[Region {
            offset: 0,
            size: 0x2000,
        }],
        &[],
    ) {
        Err(Error::MisalignedErase { size, required, .. }) => {
            assert_eq!((size, required), (0x2000, 0x4000));
        }
        other => panic!("{other:?}"),
    }
    // An image that ends after the memory.
    let long = [0u8; 0x200];
    assert!(matches!(
        ok(&[], &[segment("a", 0x7_FF00, &long)]),
        Err(Error::OutsideDetectedFlash { .. })
    ));
}

#[test]
fn two_images_do_not_share_a_page() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let backend = connected(&simulator, &mut provider);
    let first = [0u8; 0x4001];
    let second = [0u8; 0x10];
    // The first image ends in the page at 0x4000, which the second one starts on.
    match backend.check_plan(
        None,
        &[],
        &[
            segment("second", 0x4000, &second),
            segment("first", 0, &first),
        ],
    ) {
        Err(Error::OverlappingImages {
            first,
            second,
            first_end,
            second_offset,
        }) => {
            assert_eq!((first.as_str(), second.as_str()), ("first", "second"));
            assert_eq!((first_end, second_offset), (0x8000, 0x4000));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_plan_stays_in_the_pages_that_the_host_writes() {
    let simulator = with_flash(vec![
        run(2, 0x4000, 1),
        run(4, 0x4000, 7),
        run(1, 0x4000, 1),
    ]);
    let mut provider = simulator.provider();
    let backend = connected(&simulator, &mut provider);
    let data = [0u8; 0x10];
    assert!(
        backend
            .check_plan(None, &[], &[segment("a", 0x8000, &data)])
            .is_ok()
    );
    assert!(matches!(
        backend.check_plan(None, &[], &[segment("a", 0x4000, &data)]),
        Err(Error::BelowWritableFlash {
            offset: 0x4000,
            writable_from: 0x8000,
            ..
        })
    ));
    let region = Region {
        offset: 0x14000,
        size: 0x8000,
    };
    assert!(matches!(
        backend.check_plan(None, &[region], &[]),
        Err(Error::AboveWritableFlash {
            end: 0x1c000,
            writable_to: 0x18000,
            ..
        })
    ));
}

#[test]
fn the_plan_of_a_dfu_1_1_device_is_one_image_at_zero() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1());
    let mut provider = simulator.provider();
    let backend = connected(&simulator, &mut provider);
    let data = [0u8; 0x10];
    assert!(
        backend
            .check_plan(None, &[], &[segment("a", 0, &data)])
            .is_ok()
    );
    let error = backend
        .check_plan(
            None,
            &[],
            &[segment("a", 0, &data), segment("b", 0x100, &data)],
        )
        .unwrap_err();
    assert!(message(&error).contains("takes one image"), "{error}");
    let error = backend
        .check_plan(None, &[], &[segment("a", 0x100, &data)])
        .unwrap_err();
    assert!(message(&error).contains("must start at 0"), "{error}");
    let region = Region {
        offset: 0,
        size: 0x100,
    };
    let error = backend.check_plan(None, &[region], &[]).unwrap_err();
    assert!(message(&error).contains("erases by itself"), "{error}");
}

#[test]
fn an_image_does_not_end_with_one_byte_at_the_end_of_a_page() {
    // A page of 2049 bytes is not a layout of a real device. The last byte of an image of one page
    // would go alone in a block, and a device takes 2 bytes at least.
    let mut configuration = flash_configuration(vec![run(4, 2049, 7)]);
    configuration.transfer_size = 2048;
    let simulator = DfuSimulator::new(configuration);
    let mut provider = simulator.provider();
    let backend = connected(&simulator, &mut provider);
    let data = [0u8; 2049];
    assert!(matches!(
        backend.check_plan(None, &[], &[segment("a", 0, &data)]),
        Err(Error::Dfu { .. })
    ));
    assert!(
        backend
            .check_plan(None, &[], &[segment("a", 0, &data[..2048])])
            .is_ok()
    );
}

#[test]
fn an_erase_over_a_page_that_cannot_be_erased_is_refused_before_it_starts() {
    // The second page is readable and writable, and not erasable.
    let simulator = with_flash(vec![
        run(1, 0x4000, 7),
        run(1, 0x4000, 5),
        run(2, 0x4000, 7),
    ]);
    let mut provider = simulator.provider();
    let backend = connected(&simulator, &mut provider);
    let all = Region {
        offset: 0,
        size: 0x10000,
    };
    match backend.check_plan(Some(all), &[], &[]) {
        Err(Error::Dfu { message, .. }) => {
            assert!(message.contains("0x8004000"), "{message}");
            assert!(message.contains("cannot be erased"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    let before = Region {
        offset: 0,
        size: 0x4000,
    };
    assert!(backend.check_plan(None, &[before], &[]).is_ok());
}

#[test]
fn a_misaligned_erase_names_its_region_and_the_page_at_the_failing_end() {
    let simulator = with_flash(vec![run(1, 0x4000, 7), run(1, 0x1_0000, 7)]);
    let mut provider = simulator.provider();
    let backend = connected(&simulator, &mut provider);
    let region = Region {
        offset: 0,
        size: 0x8000,
    };
    let error = backend.check_plan(None, &[region], &[]).unwrap_err();
    match &error {
        Error::MisalignedErase {
            entry, required, ..
        } => {
            assert_eq!(entry, "region at 0x0");
            // The end is inside the page of 64 KiB.
            assert_eq!(*required, 0x1_0000);
        }
        other => panic!("{other:?}"),
    }
    assert!(!message(&error).contains("erase region"), "{error}");
}

#[test]
fn a_block_of_one_byte_does_not_go_on_a_page_that_cannot_be_erased() {
    // The first page is readable and writable, not erasable (option bytes). The engine would
    // write 0xFF on its second byte, so the plan refuses the image of one byte.
    let simulator = with_flash(vec![run(1, 512, 5), run(1, 512, 7)]);
    let mut provider = simulator.provider();
    let backend = connected(&simulator, &mut provider);
    let one = [0x12u8];
    match backend.check_plan(None, &[], &[segment("a", 0, &one)]) {
        Err(Error::Dfu { message, .. }) => {
            assert!(message.contains("one byte"), "{message}");
            assert!(message.contains("cannot be erased"), "{message}");
            assert!(message.contains("0x8000000"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    // Two bytes need no neighbour, and an image of one byte on a page that can be erased is fine.
    assert!(
        backend
            .check_plan(None, &[], &[segment("a", 0, &[1, 2])])
            .is_ok()
    );
    assert!(
        backend
            .check_plan(None, &[], &[segment("b", 512, &one)])
            .is_ok()
    );
}

#[test]
fn the_erased_page_of_an_offset_is_the_page_that_the_backend_erases() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let backend = connected(&simulator, &mut provider);
    let page = |offset| backend.erased_page_at(offset);
    // Four pages of 16 KiB, one of 64 KiB and three of 128 KiB.
    assert_eq!(
        page(0),
        Some(Region {
            offset: 0,
            size: 0x4000
        })
    );
    assert_eq!(
        page(0xffff),
        Some(Region {
            offset: 0xc000,
            size: 0x4000
        })
    );
    assert_eq!(
        page(0x1_0000),
        Some(Region {
            offset: 0x1_0000,
            size: 0x1_0000
        })
    );
    assert_eq!(
        page(0x3_0000),
        Some(Region {
            offset: 0x2_0000,
            size: 0x2_0000
        })
    );
    assert_eq!(page(0x8_0000), None);
    assert_eq!(page(u64::MAX), None);
}

#[test]
fn a_page_that_cannot_be_erased_has_no_erased_page() {
    // The first run is writable and not erasable (the letter `e` is 5: readable and writable).
    let simulator = with_flash(vec![run(2, 0x1000, 5), run(2, 0x1000, 7)]);
    let mut provider = simulator.provider();
    let backend = connected(&simulator, &mut provider);
    assert_eq!(backend.erased_page_at(0), None);
    assert_eq!(
        backend.erased_page_at(0x2000),
        Some(Region {
            offset: 0x2000,
            size: 0x1000
        })
    );
}

#[test]
fn a_dfu_1_1_device_has_no_erased_page() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1());
    let mut provider = simulator.provider();
    let backend = connected(&simulator, &mut provider);
    assert_eq!(backend.erased_page_at(0), None);
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let unconnected = DfuBackend::new(
        simulator.device(),
        &mut provider,
        None,
        DfuOptions::default(),
    )
    .unwrap();
    assert_eq!(unconnected.erased_page_at(0), None);
}
