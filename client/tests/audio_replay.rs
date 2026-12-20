mod common;
use common::*;
use solclient::audio::AudioQueue;

#[test]
fn recorded_blocks_decrypt_and_lost_packets_are_rebuilt_from_the_hosts_parity() {
    let dir = audio_fixtures();
    let (datagrams, crypt) = (read_video(&dir), read_audio_crypt(&dir));
    assert_eq!(datagrams.len(), 18, "3 blocks of 4 data and 2 parity datagrams");
    let mut q = AudioQueue::new(5, Some(crypt));
    let got = audio_packets(&mut q, datagrams.clone());
    assert_eq!(got.iter().map(|p| p.seq).collect::<Vec<_>>(), (got[0].seq..got[0].seq + 12).collect::<Vec<_>>());
    assert!(got.iter().all(|p| p.data.len() == 320), "every packet decrypts to a 320-byte Opus packet (512 kbit/s, 5 ms)");
    assert!(got.windows(2).all(|w| w[1].timestamp == w[0].timestamp + 5));
    // CBC's IV only touches the first 16 plaintext bytes, so length and padding cannot show a wrong IV (key id + seq + 1
    // passes both and ffmpeg decodes it without error, but only 16% of it is the tone): pin the plaintext. Update after
    // re-recording; the recorder writes the fixture only when ffmpeg decodes it to the 440 Hz tone.
    let all: Vec<u8> = got.iter().flat_map(|p| p.data.clone()).collect();
    assert_eq!(solclient::ogg::crc(&all), 0x4AE3_3756);
    assert_eq!(q.stats.recovered, 0);
    // Dropping 1 and then 2 data packets of every block but the first, as the live test does on the whole stream.
    assert_eq!(audio_fec_cross_check(&datagrams, Some(crypt)), (3, 2 * (1 + 1 + 2 + 2 + 2)));
}

#[test]
fn the_same_blocks_without_the_key_are_gaps_not_garbage() {
    let dir = audio_fixtures();
    let datagrams = read_video(&dir);
    let mut q = AudioQueue::new(5, Some(([0x55; 16], 1)));
    let got = audio_packets(&mut q, datagrams);
    assert_eq!(got.len(), 12);
    assert!(got.iter().all(|p| p.is_gap()) && q.stats.lost == 12);
}
