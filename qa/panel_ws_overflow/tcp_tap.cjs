/* Loopback TCP observer for the real HTTP upgrade and WebSocket bytes. */
const assert = require('node:assert/strict');
const net = require('node:net');

function readHeader(onHeader) {
  let pending = Buffer.alloc(0);
  return function consume(bytes) {
    pending = Buffer.concat([pending, bytes]);
    const end = pending.indexOf('\r\n\r\n');
    if (end === -1) {
      assert(pending.length < 64 * 1024, 'oversized HTTP upgrade header');
      return;
    }
    onHeader(pending.subarray(0, end + 4), pending.subarray(end + 4));
  };
}

function readFrames(onFrame, masked) {
  let pending = Buffer.alloc(0);
  return function consume(bytes) {
    pending = Buffer.concat([pending, bytes]);
    while (pending.length >= 2) {
      const opcode = pending[0] & 0x0f;
      assert.equal(Boolean(pending[1] & 0x80), masked, 'unexpected frame mask');
      let size = pending[1] & 0x7f;
      let start = 2;
      if (size === 126) {
        if (pending.length < 4) return;
        size = pending.readUInt16BE(2);
        start = 4;
      } else if (size === 127) {
        if (pending.length < 10) return;
        assert.equal(pending.readUInt32BE(2), 0, 'oversized QA frame');
        size = pending.readUInt32BE(6);
        start = 10;
      }
      assert(size <= 16 * 1024 * 1024, 'oversized QA frame');
      const payloadStart = start + (masked ? 4 : 0);
      const end = payloadStart + size;
      if (pending.length < end) return;
      const raw = pending.subarray(0, end);
      let payload = raw.subarray(payloadStart);
      pending = pending.subarray(end);
      if (masked) {
        payload = Buffer.from(payload);
        for (let i = 0; i < payload.length; i++) payload[i] ^= raw[start + (i % 4)];
      }
      // The controlled JSON-RPC traffic fits in these uncompressed, final
      // text frames. Fail if the wire changes so proof cannot omit a suffix.
      assert([1, 8, 9, 10].includes(opcode) && (raw[0] & 0xf0) === 0x80,
        'unexpected fragmented, non-text or compressed QA frame');
      onFrame(opcode, payload, raw);
    }
  };
}

async function listen(upstreamPort, onUpgrade, onError) {
  const sockets = new Set();
  const server = net.createServer(browser => {
    const gateway = net.createConnection({host: '127.0.0.1', port: upstreamPort});
    const disconnect = () => { browser.destroy(); gateway.destroy(); };
    sockets.add(disconnect);
    browser.once('close', () => sockets.delete(disconnect));
    browser.once('error', disconnect);
    gateway.once('error', disconnect);
    browser.once('end', () => gateway.end());
    gateway.once('end', () => browser.end());

    const guarded = handler => bytes => {
      try {
        handler(bytes);
      } catch (error) {
        onError(error);
        disconnect();
      }
    };
    const request = guarded(readHeader((header, rest) => {
      browser.off('data', request);
      gateway.write(header);
      if (!/^GET \/ws HTTP\/1\.1\r\n/i.test(header.toString('latin1'))) {
        if (rest.length) gateway.write(rest);
        browser.pipe(gateway);
        gateway.pipe(browser);
        return;
      }
      assert.equal(rest.length, 0, 'unexpected browser data before upgrade');
      const response = guarded(readHeader((reply, firstFrames) => {
        gateway.off('data', response);
        assert.match(reply.toString('latin1'), /^HTTP\/1\.1 101(?: |\r)/, 'Gateway upgrade');
        const onFrame = onUpgrade(disconnect);
        const inFrames = guarded(readFrames((opcode, payload, raw) =>
          onFrame('in', opcode, payload, raw, bytes => browser.write(bytes)), false));
        const outFrames = guarded(readFrames((opcode, payload, raw) =>
          onFrame('out', opcode, payload, raw, bytes => gateway.write(bytes)), true));
        gateway.on('data', inFrames);
        browser.on('data', outFrames);
        browser.write(reply);
        if (firstFrames.length) inFrames(firstFrames);
      }));
      gateway.on('data', response);
    }));
    browser.on('data', request);
  });
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      server.off('error', reject);
      resolve();
    });
  });
  assert.notEqual(server.address().port, 18790);
  server.on('error', onError);
  return {
    port: server.address().port,
    close() {
      for (const disconnect of sockets) disconnect();
      return new Promise((resolve, reject) => server.close(error => error ? reject(error) : resolve()));
    },
  };
}

module.exports = {listen};
