//! Tests of `boot_disk` in the protocol of the root program, against
//! `docs/spec/process-server.md`. `programs.rs` compares it with all other operations.

use protocol::programs::{self, Answer, Request};
use protocol::{Argument, Error, Failure, Message, TypedAnswer, TypedRequest};

const BOOT_DISK: u64 = 0x2_0037;

const fn message(label: u64, words: [u64; 4]) -> Message {
    Message {
        label,
        words,
        capability: None,
    }
}

/// "55, `0x2_0037`, `boot_disk`: says from which disk Hyle has started." All words are 0.
#[test]
fn the_request_uses_no_word() {
    assert_eq!(programs::BOOT_DISK, 55);
    let sent = message(BOOT_DISK, [0; 4]);
    assert_eq!(Request::BootDisk.encode(), sent);
    assert_eq!(Request::decode(&sent), Ok(Request::BootDisk));
    for word in 0..4 {
        for value in [1, 1 << 32, u64::MAX] {
            let mut words = [0; 4];
            words[word] = value;
            let decoded = Request::decode(&message(BOOT_DISK, words));
            assert_eq!(decoded, Err(Error::InvalidArgument(Argument::Unused)));
        }
    }
    // `group_of`, 66, is the last operation, so none comes after it.
    let decoded = Request::decode(&message(0x2_0043, [0; 4]));
    assert_eq!(decoded, Err(Error::UnknownOperation));
}

/// "The first byte of each half is the lowest one of its word. The number `5d1c0a2e-…` has the
/// bytes `2e 0a 1c 5d …`, so word 1 ends with `5d1c_0a2e`."
#[test]
fn the_answer_has_the_two_halves_of_the_number() {
    // The number `5d1c0a2e-93f4-4b6d-8e07-c1a2b3d4e5f6`, as `sfdisk` writes it on a disk.
    let bytes = [
        0x2e, 0x0a, 0x1c, 0x5d, 0xf4, 0x93, 0x6d, 0x4b, 0x8e, 0x07, 0xc1, 0xa2, 0xb3, 0xd4, 0xe5,
        0xf6,
    ];
    let id = [0x4b6d_93f4_5d1c_0a2e, 0xf6e5_d4b3_a2c1_078e];
    let mut joined = [0; 16];
    joined[..8].copy_from_slice(&u64::to_le_bytes(id[0]));
    joined[8..].copy_from_slice(&u64::to_le_bytes(id[1]));
    assert_eq!(joined, bytes);
    for id in [
        id,
        // "If the bootloader does not know the disk, both words are 0."
        [0; 2],
        // Each half can be 0 alone, and every bit can be set.
        [1, 0],
        [0, 1],
        [u64::MAX; 2],
    ] {
        let answer = Answer::BootDisk { id };
        let sent = message(0, [id[0], id[1], 0, 0]);
        assert_eq!(answer.encode(), sent);
        assert_eq!(Answer::decode(&Request::BootDisk, &sent), Ok(answer));
    }
    // Words 3 and 4 are not used.
    for words in [[1, 2, 1, 0], [1, 2, 0, 1], [0, 0, u64::MAX, 0]] {
        let decoded = Answer::decode(&Request::BootDisk, &message(0, words));
        assert_eq!(decoded, Err(Failure::Malformed));
    }
}

/// "Error: the caller is not `init`: `NotAllowed`."
#[test]
fn an_error_is_an_answer() {
    for error in [Error::NotAllowed, Error::UnknownOperation, Error::Gone] {
        let decoded = Answer::decode(&Request::BootDisk, &error.encode());
        assert_eq!(decoded, Err(Failure::Error(error)));
    }
}
