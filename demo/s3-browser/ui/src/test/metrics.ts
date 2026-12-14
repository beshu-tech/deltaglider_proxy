/** One `/_/metrics` scrape with every figure the dashboard shows; counts stay under 1,000 so no locale adds a separator. */
export const METRICS_FIXTURE = [
  '# HELP deltaglider_build_info Build information',
  '# TYPE deltaglider_build_info gauge',
  'deltaglider_build_info{version="9.9.9",backend_type="filesystem"} 1',
  '# HELP deltaglider_http_requests_total Requests',
  '# TYPE deltaglider_http_requests_total counter',
  'deltaglider_http_requests_total{operation="GetObject",status="200"} 300',
  'deltaglider_http_requests_total{operation="PutObject",status="200"} 150',
  'deltaglider_http_requests_total{operation="HeadObject",status="404"} 40',
  'deltaglider_http_requests_total{operation="GetObject",status="503"} 10',
  '# HELP deltaglider_http_request_duration_seconds Latency',
  '# TYPE deltaglider_http_request_duration_seconds histogram',
  'deltaglider_http_request_duration_seconds_bucket{operation="GetObject",le="0.005"} 100',
  'deltaglider_http_request_duration_seconds_bucket{operation="GetObject",le="0.01"} 300',
  'deltaglider_http_request_duration_seconds_bucket{operation="GetObject",le="0.025"} 480',
  'deltaglider_http_request_duration_seconds_bucket{operation="GetObject",le="+Inf"} 500',
  'deltaglider_http_request_duration_seconds_sum{operation="GetObject"} 6.25',
  'deltaglider_http_request_duration_seconds_count{operation="GetObject"} 500',
  'deltaglider_cache_size_bytes 52428800',
  'deltaglider_cache_max_bytes 104857600',
  'deltaglider_cache_utilization_ratio 0.5',
  'deltaglider_cache_miss_rate_ratio 0.25',
  'deltaglider_cache_entries 12',
  'deltaglider_cache_hits_total 75',
  'deltaglider_cache_misses_total 25',
  'process_peak_rss_bytes 268435456',
  '# HELP deltaglider_delta_encode_duration_seconds Encode',
  '# TYPE deltaglider_delta_encode_duration_seconds histogram',
  'deltaglider_delta_encode_duration_seconds_sum 0.5',
  'deltaglider_delta_encode_duration_seconds_count 20',
  '# HELP deltaglider_delta_decode_duration_seconds Decode',
  '# TYPE deltaglider_delta_decode_duration_seconds histogram',
  'deltaglider_delta_decode_duration_seconds_sum 0.06',
  'deltaglider_delta_decode_duration_seconds_count 30',
  '# HELP deltaglider_delta_compression_ratio Ratio',
  '# TYPE deltaglider_delta_compression_ratio histogram',
  'deltaglider_delta_compression_ratio_bucket{le="0.1"} 5',
  'deltaglider_delta_compression_ratio_bucket{le="0.5"} 20',
  'deltaglider_delta_compression_ratio_bucket{le="+Inf"} 20',
  'deltaglider_delta_compression_ratio_sum 4',
  'deltaglider_delta_compression_ratio_count 20',
  'deltaglider_delta_decisions_total{decision="delta"} 15',
  'deltaglider_delta_decisions_total{decision="passthrough"} 5',
  'deltaglider_delta_decisions_total{decision="reference"} 3',
  'deltaglider_codec_semaphore_available 4',
  '# HELP deltaglider_http_request_size_bytes Upload size',
  '# TYPE deltaglider_http_request_size_bytes histogram',
  'deltaglider_http_request_size_bytes_sum 2048000',
  'deltaglider_http_request_size_bytes_count 20',
  '# HELP deltaglider_http_response_size_bytes Download size',
  '# TYPE deltaglider_http_response_size_bytes histogram',
  'deltaglider_http_response_size_bytes_sum 1048576',
  'deltaglider_http_response_size_bytes_count 4',
  'deltaglider_auth_attempts_total 50',
  'deltaglider_auth_failures_total{reason="bad_signature"} 2',
  '',
].join('\n');

/** The texts that the classic and the new dashboard both show for METRICS_FIXTURE. */
export const FIXTURE_TEXTS = [
  '500', // total requests
  '12.5 ms', // average latency
  '2.0%', // server error rate
  '256.0 MiB', // peak memory
  '50.0%', // cache utilization
  '50.0 MiB of 100.0 MiB',
  '75.0%', // hit rate
  '75 hits · 25 misses',
  '12', // cache entries
  '4.2 MiB average per entry',
  '25.0 ms', // average encode
  '2.0 ms', // average decode
  '20.0%', // average compression
  '100.0 KiB', // average upload
  '256.0 KiB', // average download
  '48', // authenticated
];
