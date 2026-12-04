import {createHash, createHmac, randomBytes} from 'crypto';
import {
  bytesToHex,
  constantTimeEqual,
  hmacSha256,
  hmacSha256Hex,
  sha256,
  utf8Bytes,
} from '../src/control/sha256';

const ascii = (text: string) => Uint8Array.from(Buffer.from(text, 'latin1'));
const filled = (length: number, byte: number) => new Uint8Array(length).fill(byte);

describe('SHA-256', () => {
  test('matches the FIPS 180-4 known answers', () => {
    expect(bytesToHex(sha256(new Uint8Array(0)))).toBe(
      'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855',
    );
    expect(bytesToHex(sha256(ascii('abc')))).toBe(
      'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad',
    );
    expect(
      bytesToHex(sha256(ascii('abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq'))),
    ).toBe('248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1');
    expect(bytesToHex(sha256(filled(1_000_000, 0x61)))).toBe(
      'cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0',
    );
  });

  test('pads correctly at every length around the block boundary', () => {
    for (const length of [54, 55, 56, 57, 63, 64, 65, 119, 120, 127, 128, 129]) {
      const message = Uint8Array.from(randomBytes(length));
      expect(bytesToHex(sha256(message))).toBe(
        createHash('sha256').update(message).digest('hex'),
      );
    }
  });
});

describe('HMAC-SHA256', () => {
  test('matches the RFC 4231 known answers', () => {
    // Test case 1.
    expect(bytesToHex(hmacSha256(filled(20, 0x0b), ascii('Hi There')))).toBe(
      'b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7',
    );
    // Test case 2: a key shorter than the block.
    expect(hmacSha256Hex('Jefe', 'what do ya want for nothing?')).toBe(
      '5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843',
    );
    // Test case 3.
    expect(bytesToHex(hmacSha256(filled(20, 0xaa), filled(50, 0xdd)))).toBe(
      '773ea91e36800e46854db8ebd09181a72959098b3ef8c122d9635514ced565fe',
    );
    // Test case 6: a key longer than the block is hashed first.
    expect(
      bytesToHex(
        hmacSha256(
          filled(131, 0xaa),
          ascii('Test Using Larger Than Block-Size Key - Hash Key First'),
        ),
      ),
    ).toBe('60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54');
  });

  test('agrees with the platform implementation on arbitrary inputs', () => {
    for (const [keyLength, messageLength] of [[1, 0], [32, 200], [64, 64], [65, 1], [200, 300]]) {
      const key = Uint8Array.from(randomBytes(keyLength));
      const message = Uint8Array.from(randomBytes(messageLength));
      expect(bytesToHex(hmacSha256(key, message))).toBe(
        createHmac('sha256', key).update(message).digest('hex'),
      );
    }
  });
});

test('encodes UTF-8 like the platform encoder', () => {
  for (const text of ['', 'host-1', 'Bjørn', 'מילים', '日本語', 'a😀b', 'lone\ud800surrogate']) {
    expect(bytesToHex(utf8Bytes(text))).toBe(
      Buffer.from(new TextEncoder().encode(text)).toString('hex'),
    );
  }
});

test('compares secrets by full content', () => {
  expect(constantTimeEqual('abc123', 'abc123')).toBe(true);
  expect(constantTimeEqual('', '')).toBe(true);
  expect(constantTimeEqual('abc123', 'abc124')).toBe(false);
  expect(constantTimeEqual('abc123', 'xbc123')).toBe(false);
  expect(constantTimeEqual('abc123', 'abc12')).toBe(false);
});
