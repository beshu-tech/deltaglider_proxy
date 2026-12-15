import assert from 'node:assert/strict';
import { test } from 'vitest';
import { buildTraceBody } from '../traceRequest';

// WIRE CONTRACT: this body is POSTed verbatim to /_/api/admin/config/trace (trace.rs TraceRequest denies unknown fields).
const AUTH = { authorization: 'AWS4-HMAC-SHA256 Credential=TRACE/20260101/us-east-1/s3/aws4_request, SignedHeaders=host, Signature=0' };

test('buildTraceBody: base shape, omits empty query/source_ip and sends no `authenticated`', () => {
  assert.deepEqual(buildTraceBody({ method: 'GET', path: '/', query: '', sourceIp: '', signed: false }), { method: 'GET', path: '/' });
});

test('buildTraceBody: signed goes as an Authorization header', () => {
  assert.deepEqual(buildTraceBody({ method: 'PUT', path: '/b/k', query: '', sourceIp: '', signed: true }), { method: 'PUT', path: '/b/k', headers: AUTH });
});

test('buildTraceBody: non-empty query is included, trimmed', () => {
  assert.deepEqual(buildTraceBody({ method: 'GET', path: '/b', query: '  prefix=x/ ', sourceIp: '', signed: false }), { method: 'GET', path: '/b', query: 'prefix=x/' });
});

test('buildTraceBody: non-empty source IP is included, trimmed', () => {
  assert.deepEqual(buildTraceBody({ method: 'GET', path: '/b', query: '', sourceIp: '  203.0.113.5 ', signed: false }), { method: 'GET', path: '/b', source_ip: '203.0.113.5' });
});

test('buildTraceBody: whitespace-only query / source_ip omit the key entirely', () => {
  const onlySpaces = buildTraceBody({ method: 'GET', path: '/', query: '   ', sourceIp: '\t\n', signed: false });
  assert.deepEqual(onlySpaces, { method: 'GET', path: '/' });
  assert.ok(!('query' in onlySpaces));
  assert.ok(!('source_ip' in onlySpaces));
});

test('buildTraceBody: all fields together', () => {
  assert.deepEqual(buildTraceBody({ method: 'DELETE', path: '/b/k', query: 'list-type=2', sourceIp: '2001:db8::1', signed: true }), { method: 'DELETE', path: '/b/k', query: 'list-type=2', source_ip: '2001:db8::1', headers: AUTH });
});
