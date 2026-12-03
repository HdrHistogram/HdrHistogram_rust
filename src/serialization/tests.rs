use super::deserializer::{
    DeserializeError, Deserializer, varint_read, varint_read_slice, zig_zag_decode,
};
use super::v2_serializer::{
    counts_array_max_encoded_size, encode_counts, varint_write, zig_zag_encode,
};
use super::{
    Serializer, V2_COMPRESSED_COOKIE, V2_COOKIE, V2_HEADER_SIZE, V2DeflateSerializer,
    V2SerializeError, V2Serializer,
};
use crate::tests::helpers::histo64;
use crate::{Counter, Histogram};
use byteorder::{BigEndian, ReadBytesExt, WriteBytesExt};
use flate2::Compression;
use flate2::write::ZlibEncoder;
use num_traits::ToPrimitive;
use rand::RngExt;
use rand::distr::Distribution;
use rand::distr::uniform::{SampleUniform, Uniform};
use std::fmt::{Debug, Display};
use std::io::{Cursor, Write};
use std::iter::once;

use self::rand_varint::*;

#[path = "rand_varint.rs"]
mod rand_varint;

#[test]
fn serialize_all_zeros() {
    let h = histo64(1, 2047, 3);
    let mut s = V2Serializer::new();
    let mut vec = Vec::new();

    let bytes_written = s.serialize(&h, &mut vec).unwrap();
    assert_eq!(V2_HEADER_SIZE + 1, bytes_written);

    let mut reader = vec.as_slice();

    assert_eq!(V2_COOKIE, reader.read_u32::<BigEndian>().unwrap());
    // payload length
    assert_eq!(1, reader.read_u32::<BigEndian>().unwrap());
    // normalizing offset
    assert_eq!(0, reader.read_u32::<BigEndian>().unwrap());
    // num digits
    assert_eq!(3, reader.read_u32::<BigEndian>().unwrap());
    // lowest
    assert_eq!(1, reader.read_u64::<BigEndian>().unwrap());
    // highest
    assert_eq!(2047, reader.read_u64::<BigEndian>().unwrap());
    // conversion ratio
    assert_eq!(1.0, reader.read_f64::<BigEndian>().unwrap());
}

#[test]
fn serialize_roundtrip_all_zeros() {
    let orig = histo64(1, 2047, 3);
    let mut s = V2Serializer::new();
    let mut vec = Vec::new();

    let bytes_written = s.serialize(&orig, &mut vec).unwrap();
    assert_eq!(V2_HEADER_SIZE + 1, bytes_written);

    let mut d = Deserializer::new();

    let mut cursor = Cursor::new(vec);
    let deser: Histogram<u64> = d.deserialize(&mut cursor).unwrap();

    assert_eq!(orig.highest_trackable_value, deser.highest_trackable_value);
    assert_eq!(
        orig.lowest_discernible_value,
        deser.lowest_discernible_value
    );
    assert_eq!(
        orig.significant_value_digits,
        deser.significant_value_digits
    );
    assert_eq!(orig.bucket_count, deser.bucket_count);
    assert_eq!(orig.sub_bucket_count, deser.sub_bucket_count);
    assert_eq!(orig.sub_bucket_half_count, deser.sub_bucket_half_count);
    assert_eq!(
        orig.sub_bucket_half_count_magnitude,
        deser.sub_bucket_half_count_magnitude
    );
    assert_eq!(orig.sub_bucket_mask, deser.sub_bucket_mask);
    assert_eq!(orig.leading_zero_count_base, deser.leading_zero_count_base);
    assert_eq!(orig.unit_magnitude, deser.unit_magnitude);
    assert_eq!(orig.unit_magnitude_mask, deser.unit_magnitude_mask);
    assert_eq!(orig.highest_equivalent(orig.max_value), deser.max_value);

    // never saw a value, so min never gets set
    assert_eq!(u64::MAX, deser.min_non_zero_value);

    assert_eq!(orig.total_count, deser.total_count);
    assert_eq!(orig.counts, deser.counts);
}

#[test]
fn serialize_roundtrip_1_count_for_every_value_1_bucket() {
    let mut h = histo64(1, 2047, 3);
    assert_eq!(1, h.bucket_count);
    assert_eq!(10, h.sub_bucket_half_count_magnitude);

    for v in 0..2048 {
        h.record(v).unwrap();
    }

    let mut s = V2Serializer::new();
    let mut vec = Vec::new();

    let bytes_written = s.serialize(&h, &mut vec).unwrap();
    assert_eq!(V2_HEADER_SIZE + 2048, bytes_written);

    let mut d = Deserializer::new();

    let mut cursor = Cursor::new(vec);
    let h2: Histogram<u64> = d.deserialize(&mut cursor).unwrap();

    assert_deserialized_histogram_matches_orig(h, h2);
}

#[test]
fn serialize_roundtrip_1_count_for_every_value_2_buckets() {
    let mut h = histo64(1, 4095, 3);
    assert_eq!(2, h.bucket_count);
    assert_eq!(2048 + 1024, h.counts.len());

    for v in 0..4095 {
        h.record(v).unwrap();
    }

    let mut s = V2Serializer::new();
    let mut vec = Vec::new();

    let bytes_written = s.serialize(&h, &mut vec).unwrap();
    assert_eq!(V2_HEADER_SIZE + 2048 + 1024, bytes_written);

    let mut d = Deserializer::new();

    let mut cursor = Cursor::new(vec);
    let h2: Histogram<u64> = d.deserialize(&mut cursor).unwrap();

    assert_deserialized_histogram_matches_orig(h, h2);
}

#[test]
fn serialize_roundtrip_random_v2_u64() {
    do_serialize_roundtrip_random(V2Serializer::new(), i64::MAX as u64);
}

#[test]
fn serialize_roundtrip_random_v2_u32() {
    do_serialize_roundtrip_random(V2Serializer::new(), u32::MAX);
}

#[test]
fn serialize_roundtrip_random_v2_u16() {
    do_serialize_roundtrip_random(V2Serializer::new(), u16::MAX);
}

#[test]
fn serialize_roundtrip_random_v2_u8() {
    do_serialize_roundtrip_random(V2Serializer::new(), u8::MAX);
}

#[test]
fn serialize_roundtrip_random_v2_deflate_u64() {
    do_serialize_roundtrip_random(V2DeflateSerializer::new(), i64::MAX as u64);
}

#[test]
fn serialize_roundtrip_random_v2_deflate_u32() {
    do_serialize_roundtrip_random(V2DeflateSerializer::new(), u32::MAX);
}

#[test]
fn serialize_roundtrip_random_v2_deflate_u16() {
    do_serialize_roundtrip_random(V2DeflateSerializer::new(), u16::MAX);
}

#[test]
fn serialize_roundtrip_random_v2_deflate_u8() {
    do_serialize_roundtrip_random(V2DeflateSerializer::new(), u8::MAX);
}

#[test]
fn serialize_roundtrip_max_encoded_size() {
    let mut h = histo64(1, u64::MAX, 3);
    let counts_len = h.counts.len();

    // a count this large takes all 9 bytes of a varint
    for index in 0..counts_len {
        h.record_n(h.value_for(index), 1 << 56).unwrap();
    }

    let mut s = V2Serializer::new();
    let mut vec = Vec::new();

    let bytes_written = s.serialize(&h, &mut vec).unwrap();
    assert_eq!(
        V2_HEADER_SIZE + counts_array_max_encoded_size(counts_len).unwrap(),
        bytes_written
    );

    let mut d = Deserializer::new();

    let mut cursor = Cursor::new(vec);
    let h2: Histogram<u64> = d.deserialize(&mut cursor).unwrap();

    assert_deserialized_histogram_matches_orig(h, h2);
}

#[test]
fn deserialize_payload_len_beyond_max_encoded_size() {
    let max_len = counts_array_max_encoded_size(histo64(1, 2047, 3).counts.len()).unwrap();

    // no payload at all, so the header alone has to be enough to reject these
    for payload_len in [max_len as u32 + 1, u32::MAX] {
        let v2 = v2_bytes(payload_len, 1, 2047, 3, &[]);

        for vec in [v2_deflate_bytes(&v2), v2] {
            let res: Result<Histogram<u64>, _> =
                Deserializer::new().deserialize(&mut vec.as_slice());
            assert_eq!(
                DeserializeError::EncodedArrayTooLong.to_string(),
                res.unwrap_err().to_string()
            );
        }
    }
}

#[test]
fn deserialize_counts_up_to_end_of_counts_array() {
    // 2048 counts
    for (case, counts_or_zeros, total_count) in [
        ("a count, then zeros", vec![1, -2047], 1),
        ("zeros, then a count", vec![-2047, 1], 1),
        ("one run of zeros", vec![-2048], 0),
        ("two runs of zeros", vec![-2047, -1], 0),
        ("single zeros", vec![0; 2048], 0),
    ] {
        let payload = v2_payload(&counts_or_zeros);
        let vec = v2_bytes(payload.len() as u32, 1, 2047, 3, &payload);

        let h: Histogram<u64> = Deserializer::new()
            .deserialize(&mut vec.as_slice())
            .unwrap();
        assert_eq!(total_count, h.len(), "{case}");
    }
}

#[test]
fn deserialize_counts_past_end_of_counts_array() {
    // 2048 counts
    for (case, counts_or_zeros) in [
        ("a count past the end", vec![-2048, 1]),
        ("a zero past the end", vec![-2048, 0]),
        ("one zero too many", vec![0; 2049]),
        ("a run that ends past the end", vec![-2049]),
        ("a run past the end", vec![-2048, -1]),
        ("a run after the last count", vec![-2047, 1, -1]),
        ("a run of i64::MIN zeros", vec![i64::MIN]),
    ] {
        let payload = v2_payload(&counts_or_zeros);
        let vec = v2_bytes(payload.len() as u32, 1, 2047, 3, &payload);

        let res: Result<Histogram<u64>, _> = Deserializer::new().deserialize(&mut vec.as_slice());
        assert_eq!(
            DeserializeError::EncodedArrayTooLong.to_string(),
            res.unwrap_err().to_string(),
            "{case}"
        );
    }
}

#[test]
fn encode_counts_all_zeros() {
    let h = histo64(1, u64::MAX, 3);
    let counts_len = h.counts.len();
    let mut vec = vec![0; counts_array_max_encoded_size(counts_len).unwrap()];

    // because max is 0, it doesn't bother traversing the rest of the counts array

    let encoded_len = encode_counts(&h, &mut vec[..]).unwrap();
    assert_eq!(1, encoded_len);
    assert_eq!(0, vec[0]);

    let mut cursor = Cursor::new(vec);
    assert_eq!(0, zig_zag_decode(varint_read(&mut cursor).unwrap()));
}

#[test]
fn encode_counts_last_count_incremented() {
    let mut h = histo64(1, 2047, 3);
    let counts_len = h.counts.len();
    let mut vec = vec![0; counts_array_max_encoded_size(counts_len).unwrap()];

    assert_eq!(1, h.bucket_count);
    assert_eq!(2048, counts_len);

    // last in first (and only) bucket
    h.record(2047).unwrap();
    let encoded_len = encode_counts(&h, &mut vec[..]).unwrap();
    assert_eq!(3, encoded_len);

    let mut cursor = Cursor::new(vec);
    // 2047 zeroes. 2047 is 11 bits, so 2 7-byte chunks.
    assert_eq!(-2047, zig_zag_decode(varint_read(&mut cursor).unwrap()));
    assert_eq!(2, cursor.position());

    // then a 1
    assert_eq!(1, zig_zag_decode(varint_read(&mut cursor).unwrap()));
    assert_eq!(3, cursor.position());
}

#[test]
fn encode_counts_first_count_incremented() {
    let mut h = histo64(1, 2047, 3);
    let counts_len = h.counts.len();
    let mut vec = vec![0; counts_array_max_encoded_size(counts_len).unwrap()];

    assert_eq!(1, h.bucket_count);
    assert_eq!(2048, counts_len);

    // first position
    h.record(0).unwrap();
    let encoded_len = encode_counts(&h, &mut vec[..]).unwrap();

    assert_eq!(1, encoded_len);

    let mut cursor = Cursor::new(vec);
    // zero position has a 1
    assert_eq!(1, zig_zag_decode(varint_read(&mut cursor).unwrap()));
    assert_eq!(1, cursor.position());

    // max is 1, so rest isn't set
}

#[test]
fn encode_counts_first_and_last_count_incremented() {
    let mut h = histo64(1, 2047, 3);
    let counts_len = h.counts.len();
    let mut vec = vec![0; counts_array_max_encoded_size(counts_len).unwrap()];

    assert_eq!(1, h.bucket_count);
    assert_eq!(2048, counts_len);

    // first position
    h.record(0).unwrap();
    // last position in first (and only) bucket
    h.record(2047).unwrap();
    let encoded_len = encode_counts(&h, &mut vec[..]).unwrap();

    assert_eq!(4, encoded_len);

    let mut cursor = Cursor::new(vec);
    // zero position has a 1
    assert_eq!(1, zig_zag_decode(varint_read(&mut cursor).unwrap()));
    assert_eq!(1, cursor.position());

    // 2046 zeroes, then a 1.
    assert_eq!(-2046, zig_zag_decode(varint_read(&mut cursor).unwrap()));
    assert_eq!(3, cursor.position());

    assert_eq!(1, zig_zag_decode(varint_read(&mut cursor).unwrap()));
    assert_eq!(4, cursor.position());
}

#[test]
fn encode_counts_count_too_big() {
    let mut h = histo64(1, 2047, 3);
    let mut vec = vec![0; counts_array_max_encoded_size(h.counts.len()).unwrap()];

    // first position
    h.record_n(0, i64::MAX as u64 + 1).unwrap();
    assert_eq!(
        V2SerializeError::CountNotSerializable.to_string(),
        encode_counts(&h, &mut vec[..]).unwrap_err().to_string()
    );
}

#[test]
fn varint_write_3_bit_value() {
    let mut buf = [0; 9];
    let length = varint_write(6, &mut buf[..]);
    assert_eq!(1, length);
    assert_eq!(0x6, buf[0]);
}

#[test]
fn varint_write_7_bit_value() {
    let mut buf = [0; 9];
    let length = varint_write(127, &mut buf[..]);
    assert_eq!(1, length);
    assert_eq!(0x7F, buf[0]);
}

#[test]
fn varint_write_9_bit_value() {
    let mut buf = [0; 9];
    let length = varint_write(256, &mut buf[..]);
    assert_eq!(2, length);
    // marker high bit w/ 0's, then 9th bit (2nd bit of 2nd 7-bit group)
    assert_eq!(vec![0x80, 0x02].as_slice(), &buf[0..length]);
}

#[test]
fn varint_write_u64_max() {
    let mut buf = [0; 9];
    let length = varint_write(u64::MAX, &mut buf[..]);
    assert_eq!(9, length);
    assert_eq!(vec![0xFF; 9].as_slice(), &buf[..]);
}

#[test]
fn varint_read_u64_max() {
    let input = &mut Cursor::new(vec![0xFF; 9]);
    assert_eq!(u64::MAX, varint_read(input).unwrap());
}

#[test]
fn varint_read_u64_zero() {
    let input = &mut Cursor::new(vec![0x00; 9]);
    assert_eq!(0, varint_read(input).unwrap());
}

#[test]
fn varint_write_read_roundtrip_rand_1_byte() {
    do_varint_write_read_roundtrip_rand(1);
}

#[test]
fn varint_write_read_roundtrip_rand_2_byte() {
    do_varint_write_read_roundtrip_rand(2);
}

#[test]
fn varint_write_read_roundtrip_rand_3_byte() {
    do_varint_write_read_roundtrip_rand(3);
}

#[test]
fn varint_write_read_roundtrip_rand_4_byte() {
    do_varint_write_read_roundtrip_rand(4);
}

#[test]
fn varint_write_read_roundtrip_rand_5_byte() {
    do_varint_write_read_roundtrip_rand(5);
}

#[test]
fn varint_write_read_roundtrip_rand_6_byte() {
    do_varint_write_read_roundtrip_rand(6);
}

#[test]
fn varint_write_read_roundtrip_rand_7_byte() {
    do_varint_write_read_roundtrip_rand(7);
}

#[test]
fn varint_write_read_roundtrip_rand_8_byte() {
    do_varint_write_read_roundtrip_rand(8);
}

#[test]
fn varint_write_read_roundtrip_rand_9_byte() {
    do_varint_write_read_roundtrip_rand(9);
}

#[test]
fn varint_write_read_slice_roundtrip_rand_1_byte() {
    do_varint_write_read_slice_roundtrip_rand(1);
}

#[test]
fn varint_write_read_slice_roundtrip_rand_2_byte() {
    do_varint_write_read_slice_roundtrip_rand(2);
}

#[test]
fn varint_write_read_slice_roundtrip_rand_3_byte() {
    do_varint_write_read_slice_roundtrip_rand(3);
}

#[test]
fn varint_write_read_slice_roundtrip_rand_4_byte() {
    do_varint_write_read_slice_roundtrip_rand(4);
}

#[test]
fn varint_write_read_slice_roundtrip_rand_5_byte() {
    do_varint_write_read_slice_roundtrip_rand(5);
}

#[test]
fn varint_write_read_slice_roundtrip_rand_6_byte() {
    do_varint_write_read_slice_roundtrip_rand(6);
}

#[test]
fn varint_write_read_slice_roundtrip_rand_7_byte() {
    do_varint_write_read_slice_roundtrip_rand(7);
}

#[test]
fn varint_write_read_slice_roundtrip_rand_8_byte() {
    do_varint_write_read_slice_roundtrip_rand(8);
}

#[test]
fn varint_write_read_slice_roundtrip_rand_9_byte() {
    do_varint_write_read_slice_roundtrip_rand(9);
}

#[test]
fn zig_zag_encode_0() {
    assert_eq!(0, zig_zag_encode(0));
}

#[test]
fn zig_zag_encode_neg_1() {
    assert_eq!(1, zig_zag_encode(-1));
}

#[test]
fn zig_zag_encode_1() {
    assert_eq!(2, zig_zag_encode(1));
}

#[test]
fn zig_zag_decode_0() {
    assert_eq!(0, zig_zag_decode(0));
}

#[test]
fn zig_zag_decode_1() {
    assert_eq!(-1, zig_zag_decode(1));
}

#[test]
fn zig_zag_decode_2() {
    assert_eq!(1, zig_zag_decode(2));
}

#[test]
fn zig_zag_encode_i64_max() {
    assert_eq!(u64::MAX - 1, zig_zag_encode(i64::MAX));
}

#[test]
fn zig_zag_encode_i64_min() {
    assert_eq!(u64::MAX, zig_zag_encode(i64::MIN));
}

#[test]
fn zig_zag_decode_u64_max_to_i64_min() {
    assert_eq!(i64::MIN, zig_zag_decode(u64::MAX))
}

#[test]
fn zig_zag_decode_u64_max_penultimate_to_i64_max() {
    assert_eq!(i64::MAX, zig_zag_decode(u64::MAX - 1))
}

#[test]
fn zig_zag_roundtrip_random() {
    let mut rng = rand::make_rng::<rand::rngs::SmallRng>();

    for _ in 0..1_000_000 {
        let r: i64 = rng.random();
        let encoded = zig_zag_encode(r);
        let decoded = zig_zag_decode(encoded);

        assert_eq!(r, decoded);
    }
}

fn do_varint_write_read_roundtrip_rand(byte_length: usize) {
    assert!((1..=9).contains(&byte_length));

    let smallest_in_range = smallest_number_in_n_byte_varint(byte_length);
    let largest_in_range = largest_number_in_n_byte_varint(byte_length);

    let mut buf = [0; 9];
    // Bunch of random numbers, plus the start and end of the range
    let range = Uniform::new(smallest_in_range, largest_in_range).expect("range is non-empty");
    for i in RandomRangeIter::new(range)
        .take(100_000)
        .chain(once(smallest_in_range))
        .chain(once(largest_in_range))
    {
        buf.fill(0);
        let bytes_written = varint_write(i, &mut buf);
        assert_eq!(byte_length, bytes_written);
        assert_eq!(i, varint_read(&mut &buf[..bytes_written]).unwrap());

        // make sure the other bytes are all still 0
        assert_eq!(vec![0; 9 - bytes_written], &buf[bytes_written..]);
    }
}

fn do_varint_write_read_slice_roundtrip_rand(byte_length: usize) {
    assert!((1..=9).contains(&byte_length));

    let smallest_in_range = smallest_number_in_n_byte_varint(byte_length);
    let largest_in_range = largest_number_in_n_byte_varint(byte_length);

    let mut buf = [0; 9];

    // Bunch of random numbers, plus the start and end of the range
    let range = Uniform::new(smallest_in_range, largest_in_range).expect("range is non-empty");
    for i in RandomRangeIter::new(range)
        .take(100_000)
        .chain(once(smallest_in_range))
        .chain(once(largest_in_range))
    {
        buf.fill(0);
        let bytes_written = varint_write(i, &mut buf);
        assert_eq!(byte_length, bytes_written);
        assert_eq!((i, bytes_written), varint_read_slice(&buf[..bytes_written]));

        // make sure the other bytes are all still 0
        assert_eq!(vec![0; 9 - bytes_written], &buf[bytes_written..]);
    }
}

/// A V2 header for the given bounds that announces `payload_len` bytes of payload, followed by
/// `payload`.
fn v2_bytes(payload_len: u32, low: u64, high: u64, digits: u32, payload: &[u8]) -> Vec<u8> {
    let mut vec = Vec::new();

    vec.write_u32::<BigEndian>(V2_COOKIE).unwrap();
    vec.write_u32::<BigEndian>(payload_len).unwrap();
    // normalizing offset
    vec.write_u32::<BigEndian>(0).unwrap();
    vec.write_u32::<BigEndian>(digits).unwrap();
    vec.write_u64::<BigEndian>(low).unwrap();
    vec.write_u64::<BigEndian>(high).unwrap();
    // conversion ratio
    vec.write_f64::<BigEndian>(1.0).unwrap();
    assert_eq!(V2_HEADER_SIZE, vec.len());

    vec.extend_from_slice(payload);
    vec
}

/// The payload that `encode_counts` would write for these numbers: a count as it is, and a run of
/// zeros as the negative of its length.
fn v2_payload(counts_or_zeros: &[i64]) -> Vec<u8> {
    let mut payload = Vec::new();
    let mut buf = [0; 9];

    for &count_or_zeros in counts_or_zeros {
        let bytes_written = varint_write(zig_zag_encode(count_or_zeros), &mut buf);
        payload.extend_from_slice(&buf[..bytes_written]);
    }

    payload
}

/// `v2`, compressed and framed the way `V2DeflateSerializer` does it.
fn v2_deflate_bytes(v2: &[u8]) -> Vec<u8> {
    let mut vec = Vec::new();

    vec.write_u32::<BigEndian>(V2_COMPRESSED_COOKIE).unwrap();
    // placeholder for length
    vec.write_u32::<BigEndian>(0).unwrap();

    let mut compressor = ZlibEncoder::new(&mut vec, Compression::default());
    compressor.write_all(v2).unwrap();
    let _ = compressor.finish().unwrap();

    let compressed_len = vec.len() - 8;
    (&mut vec[4..8])
        .write_u32::<BigEndian>(compressed_len as u32)
        .unwrap();

    vec
}

fn do_serialize_roundtrip_random<S, T>(mut serializer: S, max_count: T)
where
    S: Serializer,
    T: Counter + Debug + Display + SampleUniform + ToPrimitive,
{
    let mut d = Deserializer::new();
    let mut vec = Vec::new();
    let mut count_rng = rand::make_rng::<rand::rngs::SmallRng>();
    let mut varint_rng = rand::make_rng::<rand::rngs::SmallRng>();

    let range = Uniform::<T>::new(T::one(), max_count).expect("range is non-empty");
    for _ in 0..100 {
        vec.clear();
        let mut h = Histogram::<T>::new_with_bounds(1, u64::MAX, 3).unwrap();

        for value in RandomVarintEncodedLengthIter::new(&mut varint_rng).take(1000) {
            let count = range.sample(&mut count_rng);
            // don't let accumulated per-value count exceed max_count
            let existing_count = h.count_at(value);
            let sum = existing_count.saturating_add(count);
            if sum >= max_count {
                // cap it to max count
                h.record_n(value, max_count - existing_count).unwrap();
            } else {
                // sum won't exceed max_count
                h.record_n(value, count).unwrap();
            }
        }

        let bytes_written = serializer.serialize(&h, &mut vec).unwrap();
        assert_eq!(bytes_written, vec.len());

        let mut cursor = Cursor::new(&vec);
        let h2: Histogram<T> = d.deserialize(&mut cursor).unwrap();

        assert_deserialized_histogram_matches_orig(h, h2);
    }
}

fn assert_deserialized_histogram_matches_orig<T: Counter + Debug>(
    orig: Histogram<T>,
    deser: Histogram<T>,
) {
    assert_eq!(orig.highest_trackable_value, deser.highest_trackable_value);
    assert_eq!(
        orig.lowest_discernible_value,
        deser.lowest_discernible_value
    );
    assert_eq!(
        orig.significant_value_digits,
        deser.significant_value_digits
    );
    assert_eq!(orig.bucket_count, deser.bucket_count);
    assert_eq!(orig.sub_bucket_count, deser.sub_bucket_count);
    assert_eq!(orig.sub_bucket_half_count, deser.sub_bucket_half_count);
    assert_eq!(
        orig.sub_bucket_half_count_magnitude,
        deser.sub_bucket_half_count_magnitude
    );
    assert_eq!(orig.sub_bucket_mask, deser.sub_bucket_mask);
    assert_eq!(orig.leading_zero_count_base, deser.leading_zero_count_base);
    assert_eq!(orig.unit_magnitude, deser.unit_magnitude);
    assert_eq!(orig.unit_magnitude_mask, deser.unit_magnitude_mask);

    // in buckets past the first, can only match up to precision in that bucket
    assert_eq!(orig.highest_equivalent(orig.max_value), deser.max_value);
    assert_eq!(
        orig.lowest_equivalent(orig.min_non_zero_value),
        deser.min_non_zero_value
    );

    assert_eq!(orig.counts, deser.counts);

    // total counts will not equal if any individual count has saturated at a point where that did
    // *not* saturate the total count: the deserialized one will have missed the lost increments.
    assert!(orig.total_count >= deser.total_count);
    assert_eq!(
        deser.total_count,
        deser
            .counts
            .iter()
            .fold(0_u64, |acc, &i| acc.saturating_add(i.as_u64()))
    );
}

struct RandomRangeIter<T: SampleUniform> {
    range: Uniform<T>,
    rng: rand::rngs::SmallRng,
}

impl<T: SampleUniform> RandomRangeIter<T> {
    fn new(range: Uniform<T>) -> RandomRangeIter<T> {
        RandomRangeIter {
            rng: rand::make_rng::<rand::rngs::SmallRng>(),
            range,
        }
    }
}

impl<T: SampleUniform> Iterator for RandomRangeIter<T> {
    type Item = T;

    fn next(&mut self) -> Option<Self::Item> {
        Some(self.range.sample(&mut self.rng))
    }
}
