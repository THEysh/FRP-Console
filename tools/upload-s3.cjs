'use strict';

/*
 * 零依赖 S3 兼容上传脚本（AWS Signature V4 + Path-Style），供 release.yml 同步自动更新产物到雨云对象存储等 S3 兼容服务。
 * 相比 aws-cli：不受 AWS CLI v2.23+ 默认附加 CRC32 分片校验头影响，不依赖额外工具，Windows/Linux/macOS 行为一致。
 *
 * 环境变量：
 *   ROS_ENDPOINT    例如 https://cn-nb1.rains3.com
 *   ROS_BUCKET      例如 frp-console
 *   ROS_ACCESS_KEY  Access Key
 *   ROS_SECRET_KEY  Secret Key
 *   ROS_REGION      默认 cn-nb1（也可传 us-east-1）
 *
 * 用法：
 *   node tools/upload-s3.cjs put <本地文件> <远端Key> [--cache-control="no-cache, max-age=60"]
 *   node tools/upload-s3.cjs delete <远端Key>
 */

const fs = require('node:fs');
const https = require('node:https');
const http = require('node:http');
const crypto = require('node:crypto');

function hmac(key, data) {
  return crypto.createHmac('sha256', key).update(data).digest();
}

function sha256Hex(data) {
  return crypto.createHash('sha256').update(data).digest('hex');
}

function sha256File(filePath) {
  return new Promise((resolve, reject) => {
    const hash = crypto.createHash('sha256');
    const stream = fs.createReadStream(filePath);
    stream.on('data', (chunk) => hash.update(chunk));
    stream.on('end', () => resolve(hash.digest('hex')));
    stream.on('error', reject);
  });
}

function encodeS3Key(key) {
  return String(key || '')
    .replace(/^\/+/, '')
    .split('/')
    .map((seg) => encodeURIComponent(seg).replace(/[!'()*]/g, (c) => `%${c.charCodeAt(0).toString(16).toUpperCase()}`))
    .join('/');
}

function s3Request({ endpoint, bucket, accessKey, secretKey, region = 'cn-nb1', method, key, filePath = '', cacheControl = '', payloadHashOverride = '' }) {
  return new Promise((resolve, reject) => {
    const url = new URL(endpoint);
    const host = url.host;
    const isHttps = url.protocol === 'https:';
    const basePath = url.pathname.replace(/\/+$/, '');
    const reqPath = `${basePath}/${encodeURIComponent(bucket)}/${encodeS3Key(key)}`;

    const prepare = payloadHashOverride
      ? Promise.resolve(payloadHashOverride)
      : (filePath ? sha256File(filePath) : Promise.resolve(sha256Hex(Buffer.alloc(0))));
    prepare.then((payloadHash) => {
      const now = new Date();
      const amzDate = now.toISOString().replace(/[:-]|\.\d{3}/g, '');
      const dateStamp = amzDate.slice(0, 8);
      const headerMap = {
        host,
        'x-amz-content-sha256': payloadHash,
        'x-amz-date': amzDate,
      };
      if (cacheControl) headerMap['cache-control'] = cacheControl;

      const sortedKeys = Object.keys(headerMap).sort();
      const canonicalHeaders = sortedKeys.map((k) => `${k}:${headerMap[k]}\n`).join('');
      const signedHeaders = sortedKeys.join(';');
      const canonicalRequest = [method, reqPath, '', canonicalHeaders, signedHeaders, payloadHash].join('\n');
      const credentialScope = `${dateStamp}/${region}/s3/aws4_request`;
      const stringToSign = ['AWS4-HMAC-SHA256', amzDate, credentialScope, sha256Hex(canonicalRequest)].join('\n');

      const kDate = hmac(`AWS4${secretKey}`, dateStamp);
      const kRegion = hmac(kDate, region);
      const kService = hmac(kRegion, 's3');
      const kSigning = hmac(kService, 'aws4_request');
      const signature = crypto.createHmac('sha256', kSigning).update(stringToSign).digest('hex');
      const authorization = `AWS4-HMAC-SHA256 Credential=${accessKey}/${credentialScope}, SignedHeaders=${signedHeaders}, Signature=${signature}`;

      const reqHeaders = {
        Host: host,
        'x-amz-date': amzDate,
        'x-amz-content-sha256': payloadHash,
        Authorization: authorization,
      };
      if (cacheControl) reqHeaders['Cache-Control'] = cacheControl;
      if (filePath) reqHeaders['Content-Length'] = fs.statSync(filePath).size;

      const mod = isHttps ? https : http;
      const req = mod.request({
        hostname: url.hostname,
        port: url.port || (isHttps ? 443 : 80),
        path: reqPath,
        method,
        headers: reqHeaders,
        timeout: 600000,
      }, (res) => {
        const chunks = [];
        res.on('data', (c) => chunks.push(c));
        res.on('end', () => {
          const text = Buffer.concat(chunks).toString('utf8');
          resolve({ status: res.statusCode || 0, body: text });
        });
      });
      req.on('timeout', () => req.destroy(new Error('S3 请求超时')));
      req.on('error', reject);

      if (filePath) {
        const stream = fs.createReadStream(filePath);
        stream.on('error', (err) => { req.destroy(err); });
        stream.pipe(req);
      } else {
        req.end();
      }
    }).catch(reject);
  });
}

async function s3RequestWithRetry(opts, maxAttempts = 3) {
  const payloadHashOverride = opts.filePath ? await sha256File(opts.filePath) : '';
  let lastErr = null;
  for (let attempt = 1; attempt <= maxAttempts; attempt++) {
    try {
      const res = await s3Request({ ...opts, payloadHashOverride });
      if (res.status >= 200 && res.status < 300) return res;
      const retryable = res.status === 408 || res.status === 429 || res.status >= 500;
      if (!retryable || attempt === maxAttempts) return res;
      lastErr = new Error(`HTTP ${res.status}: ${res.body.slice(0, 200)}`);
    } catch (e) {
      lastErr = e;
      if (attempt === maxAttempts) throw e;
    }
    const waitMs = attempt * 3000;
    console.warn(`[upload-s3] 第 ${attempt}/${maxAttempts} 次失败（${lastErr.message}），${waitMs / 1000}s 后重试...`);
    await new Promise((r) => setTimeout(r, waitMs));
  }
  throw lastErr || new Error('上传失败');
}

async function main() {
  const args = process.argv.slice(2);
  const cmd = args[0];
  const endpoint = String(process.env.ROS_ENDPOINT || '').trim();
  const bucket = String(process.env.ROS_BUCKET || '').trim();
  const accessKey = String(process.env.ROS_ACCESS_KEY || '').trim();
  const secretKey = String(process.env.ROS_SECRET_KEY || '').trim();
  const region = String(process.env.ROS_REGION || 'cn-nb1').trim();

  if (!endpoint || !bucket || !accessKey || !secretKey) {
    console.error('缺少环境变量：ROS_ENDPOINT / ROS_BUCKET / ROS_ACCESS_KEY / ROS_SECRET_KEY');
    process.exit(2);
  }

  if (cmd === 'put') {
    const filePath = args[1];
    const key = args[2];
    const ccArg = args.find((a) => a.startsWith('--cache-control='));
    const cacheControl = ccArg ? ccArg.slice('--cache-control='.length) : '';
    if (!filePath || !key || !fs.existsSync(filePath)) {
      console.error('用法: node tools/upload-s3.cjs put <本地文件> <远端Key> [--cache-control=...]');
      process.exit(2);
    }
    const sizeMb = (fs.statSync(filePath).size / 1048576).toFixed(2);
    const t0 = Date.now();
    const res = await s3RequestWithRetry({ endpoint, bucket, accessKey, secretKey, region, method: 'PUT', key, filePath, cacheControl });
    if (res.status < 200 || res.status >= 300) {
      console.error(`PUT ${key} 失败 (HTTP ${res.status}): ${res.body.slice(0, 400)}`);
      process.exit(1);
    }
    const sec = ((Date.now() - t0) / 1000).toFixed(1);
    console.log(`✓ PUT ${key} (${sizeMb} MB, ${sec}s) -> HTTP ${res.status}`);
    return;
  }

  if (cmd === 'delete') {
    const key = args[1];
    if (!key) {
      console.error('用法: node tools/upload-s3.cjs delete <远端Key>');
      process.exit(2);
    }
    const res = await s3Request({ endpoint, bucket, accessKey, secretKey, region, method: 'DELETE', key });
    if (res.status < 200 || res.status >= 300) {
      console.error(`DELETE ${key} 失败 (HTTP ${res.status}): ${res.body.slice(0, 400)}`);
      process.exit(1);
    }
    console.log(`✓ DELETE ${key} -> HTTP ${res.status}`);
    return;
  }

  console.error('未知命令，支持: put / delete');
  process.exit(2);
}

if (require.main === module) {
  main().catch((e) => {
    console.error('[upload-s3] 错误:', e && e.message ? e.message : e);
    process.exit(1);
  });
}

module.exports = { s3Request, s3RequestWithRetry, encodeS3Key };
