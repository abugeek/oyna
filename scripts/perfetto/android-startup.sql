-- Single-viewer capture. All offsets are ms from first output release.
-- Callback arrival may lag the render timestamp. Only oyna_startup is
-- suitable for the presentation budget. OEM BLAST slices can be absent.
WITH releases AS (
  SELECT ts, lead(ts) OVER (ORDER BY ts) AS next_ts, dur
  FROM slice WHERE name = 'Oyna.firstRelease' AND dur >= 0
), window_frames AS (
  -- MainActivity redraw and the corresponding display frame. The app
  -- window covers the video until a redraw removes the opening curtain.
  SELECT app.ts, display.ts + display.dur AS presented
  FROM actual_frame_timeline_slice app
  JOIN actual_frame_timeline_slice display USING (display_frame_token)
  WHERE app.layer_name LIKE '%oyna.abugeek.android/oyna.abugeek.mobile.MainActivity#%'
    AND app.display_frame_token > 0 AND display.layer_name IS NULL
    AND display.dur > 0 AND app.present_type != 'Dropped Frame'
), events AS (
  SELECT r.ts, r.dur, (s.ts - r.ts) / 1e6 AS ms,
    CASE WHEN s.name = 'Oyna.reveal' THEN (
      SELECT min(presented) FROM window_frames
      WHERE ts >= s.ts AND presented < min(coalesce(r.next_ts, trace_end()), r.ts + 1000000000)
    ) END AS window_ts,
    CASE
      WHEN s.name = 'Oyna.reveal' THEN 'reveal'
      WHEN s.name = 'Oyna.controls' THEN 'controls'
      WHEN s.name = 'Oyna.nextRelease' THEN 'second'
      WHEN s.name = 'Oyna.firstRenderCallback' THEN 'callback'
      WHEN s.name LIKE 'onFrameAvailable - SurfaceView%oyna.abugeek.android%MainActivity%'
           AND s.name NOT LIKE '%mTransactionReadyCallback%' THEN 'queued'
      WHEN s.name LIKE 'transactionCallback - SurfaceView%oyna.abugeek.android%MainActivity%' THEN 'transaction'
      WHEN s.name LIKE 'releaseBufferCallback - SurfaceView%oyna.abugeek.android%MainActivity%' THEN 'returned'
    END AS stage
  FROM releases r LEFT JOIN slice s
    ON s.ts >= r.ts AND s.ts < min(coalesce(r.next_ts, trace_end()), r.ts + 1000000000)
)
SELECT row_number() OVER (ORDER BY ts) AS attempt,
  round(dur / 1e6, 3) AS release_call_ms,
  round(min(ms) FILTER (WHERE stage = 'reveal'), 3) AS reveal_request_ms,
  round(min(ms) FILTER (WHERE stage = 'queued'), 3) AS buffer_available_ms,
  round(min(ms) FILTER (WHERE stage = 'transaction'), 3) AS transaction_callback_ms,
  round((min(window_ts) - ts) / 1e6, 3) AS window_display_ms,
  round(min(ms) FILTER (WHERE stage = 'second'), 3) AS second_release_ms,
  round(min(ms) FILTER (WHERE stage = 'returned'), 3) AS buffer_return_ms,
  round(min(ms) FILTER (WHERE stage = 'controls'), 3) AS controls_ms,
  round(min(ms) FILTER (WHERE stage = 'callback'), 3) AS render_callback_ms
FROM events GROUP BY ts ORDER BY ts;
