import { createHash } from 'node:crypto';
import { closeSync, openSync, readSync, writeFileSync } from 'node:fs';
import { basename } from 'node:path';

export function sha256File(filePath) {
  const hash = createHash('sha256');
  const buffer = Buffer.allocUnsafe(256 * 1024);
  const fd = openSync(filePath, 'r');
  try {
    let count;
    while ((count = readSync(fd, buffer, 0, buffer.length, null)) > 0) {
      hash.update(buffer.subarray(0, count));
    }
    return hash.digest('hex');
  } finally {
    closeSync(fd);
  }
}

export function writeSha256File(filePath) {
  const digest = sha256File(filePath);
  const shaPath = `${filePath}.sha256`;
  writeFileSync(shaPath, `${digest}  ${basename(filePath)}\n`);
  return shaPath;
}
