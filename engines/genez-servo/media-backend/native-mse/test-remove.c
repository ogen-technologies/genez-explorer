/* SPDX-License-Identifier: LGPL-2.1-or-later */
#include <gst/mse/mse.h>
#include <gst/mse/gstsourcebuffer-private.h>
#include <gst/mse/gstmediasourcesamplemap-private.h>
#include <gst/mse/gstmediasourcetrackbuffer-private.h>

static GstSample *
sample_at (guint dts, guint pts, gboolean key)
{
  GstBuffer *buffer = gst_buffer_new_allocate (NULL, 16, NULL);
  GST_BUFFER_PTS (buffer) = pts * GST_SECOND;
  GST_BUFFER_DTS (buffer) = dts * GST_SECOND;
  GST_BUFFER_DURATION (buffer) = GST_SECOND;
  if (!key)
    GST_BUFFER_FLAG_SET (buffer, GST_BUFFER_FLAG_DELTA_UNIT);
  GstSample *sample = gst_sample_new (buffer, NULL, NULL, NULL);
  gst_buffer_unref (buffer);
  return sample;
}

static void
partial_gop_is_removed_to_next_keyframe (void)
{
  GstMediaSourceTrackBuffer *buffer = gst_media_source_track_buffer_new ();
  for (guint i = 0; i < 10; i++) {
    GstSample *sample = sample_at (i, i, i % 4 == 0);
    gst_media_source_track_buffer_add (buffer, sample);
    gst_sample_unref (sample);
  }
  g_assert_cmpuint (gst_media_source_track_buffer_get_storage_size (buffer), ==, 160);
  g_assert_cmpuint (gst_media_source_track_buffer_remove_range (buffer,
          GST_SECOND, GST_SECOND + 1), ==, 48);
  g_assert_cmpuint (gst_media_source_track_buffer_get_storage_size (buffer), ==, 112);
  GArray *ranges = gst_media_source_track_buffer_get_ranges (buffer);
  g_assert_cmpuint (ranges->len, ==, 2);
  GstMediaSourceRange first = g_array_index (ranges, GstMediaSourceRange, 0);
  GstMediaSourceRange second = g_array_index (ranges, GstMediaSourceRange, 1);
  g_assert_cmpuint (first.start, ==, 0);
  g_assert_cmpuint (first.end, ==, GST_SECOND);
  g_assert_cmpuint (second.start, ==, 4 * GST_SECOND);
  g_assert_cmpuint (second.end, ==, 10 * GST_SECOND);
  g_array_unref (ranges);
  g_assert_cmpuint (gst_media_source_track_buffer_remove_range (buffer,
          8 * GST_SECOND, GST_CLOCK_TIME_NONE), ==, 32);
  gst_object_unref (buffer);
}

static void
presentation_timestamps_remove_decode_dependents (void)
{
  GstMediaSourceSampleMap *map = gst_media_source_sample_map_new ();
  // Decode order differs from presentation order. Removing the P frame at
  // presentation t=3 also removes its dependent B frames at t=1 and t=2.
  const guint pts[] = {0, 3, 1, 2, 4, 7, 5, 6};
  for (guint i = 0; i < G_N_ELEMENTS (pts); i++) {
    GstSample *sample = sample_at (i, pts[i], i % 4 == 0);
    gst_media_source_sample_map_add (map, sample);
    gst_sample_unref (sample);
  }
  g_assert_cmpuint (gst_media_source_sample_map_remove_range (map,
          3 * GST_SECOND, 3 * GST_SECOND + 1), ==, 48);
  g_assert_cmpuint (gst_media_source_sample_map_get_size (map), ==, 5);
  g_assert_cmpuint (gst_media_source_sample_map_get_storage_size (map), ==, 80);
  gst_object_unref (map);
}

static void
public_remove_has_real_updating_and_events (void)
{
  GstMediaSource *source = gst_media_source_new ();
  GstMseSrc *src = g_object_new (GST_TYPE_MSE_SRC, NULL);
  gst_media_source_attach (source, src);
  GError *error = NULL;
  GstSourceBuffer *buffer = gst_media_source_add_source_buffer (source,
      "video/webm;codecs=vp8", &error);
  g_assert_no_error (error);
  g_assert_nonnull (buffer);
  g_assert_true (gst_media_source_set_duration (source, 10 * GST_SECOND, &error));
  g_assert_no_error (error);
  g_assert_false (gst_source_buffer_remove (buffer, 3 * GST_SECOND,
          2 * GST_SECOND, &error));
  g_assert_error (error, GST_MEDIA_SOURCE_ERROR, GST_MEDIA_SOURCE_ERROR_TYPE);
  g_clear_error (&error);
  g_assert_true (gst_source_buffer_remove (buffer, 0, GST_SECOND, &error));
  g_assert_no_error (error);
  gint64 deadline = g_get_monotonic_time () + G_TIME_SPAN_SECOND * 2;
  while (gst_source_buffer_get_updating (buffer) && g_get_monotonic_time () < deadline)
    g_usleep (1000);
  g_assert_false (gst_source_buffer_get_updating (buffer));
  g_assert_true (gst_source_buffer_abort (buffer, &error));
  g_assert_no_error (error);
  deadline = g_get_monotonic_time () + G_TIME_SPAN_SECOND * 2;
  while (gst_source_buffer_get_updating (buffer) && g_get_monotonic_time () < deadline)
    g_usleep (1000);
  g_assert_false (gst_source_buffer_get_updating (buffer));
  gst_media_source_detach (source);
  gst_object_unref (buffer);
  gst_object_unref (src);
  gst_object_unref (source);
}

static void
completed (GstSourceBuffer * buffer, gpointer count)
{
  g_atomic_int_inc ((gint *) count);
}

static void
wait_completed (GstSourceBuffer * buffer, gint * count, gint expected)
{
  gint64 deadline = g_get_monotonic_time () + G_TIME_SPAN_SECOND * 5;
  while ((gst_source_buffer_get_updating (buffer) ||
          g_atomic_int_get (count) < expected) &&
      g_get_monotonic_time () < deadline)
    g_usleep (1000);
  g_assert_false (gst_source_buffer_get_updating (buffer));
  g_assert_cmpint (g_atomic_int_get (count), ==, expected);
}

static void
real_webm_append_and_remove_changes_buffered (void)
{
  const gchar *path = g_getenv ("GENEZ_MSE_TEST_MEDIA");
  g_assert_nonnull (path);
  gchar *data = NULL;
  gsize length = 0;
  GError *error = NULL;
  g_assert_true (g_file_get_contents (path, &data, &length, &error));
  g_assert_no_error (error);
  GstMediaSource *source = gst_media_source_new ();
  GstMseSrc *src = g_object_new (GST_TYPE_MSE_SRC, NULL);
  gst_media_source_attach (source, src);
  GstSourceBuffer *buffer = gst_media_source_add_source_buffer (source,
      "video/webm;codecs=vp8", &error);
  g_assert_no_error (error);
  gint count = 0;
  g_signal_connect (buffer, "on-update-end", G_CALLBACK (completed), &count);
  GstBuffer *bytes = gst_buffer_new_allocate (NULL, length, NULL);
  gst_buffer_fill (bytes, 0, data, length);
  g_assert_true (gst_source_buffer_append_buffer (buffer, bytes, &error));
  g_assert_no_error (error);
  wait_completed (buffer, &count, 1);
  g_assert_true (gst_media_source_end_of_stream (source,
          GST_MEDIA_SOURCE_EOS_ERROR_NONE, &error));
  g_assert_no_error (error);
  g_assert_cmpint (gst_media_source_get_ready_state (source), ==,
      GST_MEDIA_SOURCE_READY_STATE_ENDED);
  GArray *ranges = gst_source_buffer_get_buffered (buffer, &error);
  g_assert_no_error (error);
  g_assert_cmpuint (ranges->len, ==, 1);
  GstMediaSourceRange before = g_array_index (ranges, GstMediaSourceRange, 0);
  g_assert_cmpuint (before.start, ==, 0);
  g_assert_cmpuint (before.end, >=, 2900 * GST_MSECOND);
  g_array_unref (ranges);
  g_assert_true (gst_source_buffer_is_range_buffered (buffer,
          100 * GST_MSECOND, 800 * GST_MSECOND));
  g_assert_true (gst_source_buffer_is_range_buffered (buffer, 0, before.end));
  g_assert_true (gst_source_buffer_remove (buffer, 0,
          1100 * GST_MSECOND, &error));
  g_assert_no_error (error);
  wait_completed (buffer, &count, 2);
  ranges = gst_source_buffer_get_buffered (buffer, &error);
  g_assert_no_error (error);
  g_assert_cmpuint (ranges->len, ==, 1);
  GstMediaSourceRange after = g_array_index (ranges, GstMediaSourceRange, 0);
  g_assert_cmpuint (after.start, ==, 2 * GST_SECOND);
  g_assert_cmpuint (after.end, ==, before.end);
  g_array_unref (ranges);
  g_assert_true (gst_source_buffer_remove (buffer, 0,
          GST_CLOCK_TIME_NONE, &error));
  g_assert_no_error (error);
  wait_completed (buffer, &count, 3);
  ranges = gst_source_buffer_get_buffered (buffer, &error);
  g_assert_no_error (error);
  g_assert_cmpuint (ranges->len, ==, 0);
  g_array_unref (ranges);
  const gint64 offsets[] = {500 * GST_MSECOND, -500 * (gint64) GST_MSECOND};
  for (guint i = 0; i < G_N_ELEMENTS (offsets); i++) {
    g_assert_true (gst_source_buffer_abort (buffer, &error));
    g_assert_no_error (error);
    gint64 deadline = g_get_monotonic_time () + G_TIME_SPAN_SECOND * 3;
    while (gst_source_buffer_get_updating (buffer) &&
        g_get_monotonic_time () < deadline)
      g_usleep (1000);
    g_assert_false (gst_source_buffer_get_updating (buffer));
    g_assert_true (gst_source_buffer_set_timestamp_offset (buffer,
            (GstClockTime) offsets[i], &error));
    g_assert_no_error (error);
    g_assert_cmpint ((gint64) gst_source_buffer_get_timestamp_offset (buffer),
        ==, offsets[i]);
    bytes = gst_buffer_new_allocate (NULL, length, NULL);
    gst_buffer_fill (bytes, 0, data, length);
    g_assert_true (gst_source_buffer_append_buffer (buffer, bytes, &error));
    g_assert_no_error (error);
    wait_completed (buffer, &count, 4 + i * 2);
    ranges = gst_source_buffer_get_buffered (buffer, &error);
    g_assert_no_error (error);
    g_assert_cmpuint (ranges->len, ==, 1);
    GstMediaSourceRange shifted = g_array_index (ranges, GstMediaSourceRange, 0);
    // A negative offset drops the first keyframe and its dependent frames;
    // the next random-access point is the first decodable sample at t=0.5.
    g_assert_cmpuint (shifted.start, ==, 500 * GST_MSECOND);
    g_assert_cmpuint (shifted.end, ==, before.end + offsets[i]);
    g_array_unref (ranges);
    g_assert_true (gst_source_buffer_remove (buffer, 0,
            GST_CLOCK_TIME_NONE, &error));
    g_assert_no_error (error);
    wait_completed (buffer, &count, 5 + i * 2);
  }
  g_free (data);
  gst_media_source_detach (source);
  gst_object_unref (buffer);
  gst_object_unref (src);
  gst_object_unref (source);
}

static void
two_source_buffers_accept_fragmented_video_and_audio (void)
{
  GstMediaSource *source = gst_media_source_new ();
  GstMseSrc *src = g_object_new (GST_TYPE_MSE_SRC, NULL);
  gst_media_source_attach (source, src);
  GError *error = NULL;
  const gchar *mime[] = {"video/webm;codecs=vp8", "audio/webm;codecs=opus"};
  const gchar *fixture[] = {"GENEZ_MSE_TEST_MEDIA", "GENEZ_MSE_TEST_AUDIO"};
  GstSourceBuffer *buffers[2];
  gchar *data[2];
  gsize length[2];
  gint count[2] = {0, 0};
  for (guint i = 0; i < 2; i++) {
    buffers[i] = gst_media_source_add_source_buffer (source, mime[i], &error);
    g_assert_no_error (error);
    g_assert_nonnull (buffers[i]);
    g_signal_connect (buffers[i], "on-update-end", G_CALLBACK (completed), &count[i]);
    g_assert_true (g_file_get_contents (g_getenv (fixture[i]), &data[i], &length[i], &error));
    g_assert_no_error (error);
  }
  // Independent headers arrive at different times. Previously the first init
  // returned without releasing MseSrc's media-source mutex, blocking the next.
  for (gsize offset = 0; offset < MAX (length[0], length[1]); offset += 701) {
    for (guint i = 0; i < 2; i++) {
      if (offset >= length[i])
        continue;
      gsize size = MIN ((gsize) 701, length[i] - offset);
      GstBuffer *bytes = gst_buffer_new_allocate (NULL, size, NULL);
      gst_buffer_fill (bytes, 0, data[i] + offset, size);
      gint expected = count[i] + 1;
      g_assert_true (gst_source_buffer_append_buffer (buffers[i], bytes, &error));
      g_assert_no_error (error);
      wait_completed (buffers[i], &count[i], expected);
    }
  }
  g_assert_true (gst_media_source_set_duration (source, 3 * GST_SECOND, &error));
  g_assert_no_error (error);
  g_assert_true (gst_media_source_end_of_stream (source,
          GST_MEDIA_SOURCE_EOS_ERROR_NONE, &error));
  g_assert_no_error (error);
  g_assert_cmpuint (gst_mse_src_get_n_audio (src), ==, 1);
  g_assert_cmpuint (gst_mse_src_get_n_video (src), ==, 1);
  g_assert_cmpint (gst_mse_src_get_ready_state (src), >=,
      GST_MSE_SRC_READY_STATE_HAVE_METADATA);
  for (guint i = 0; i < 2; i++) {
    GArray *ranges = gst_source_buffer_get_buffered (buffers[i], &error);
    g_assert_no_error (error);
    g_assert_cmpuint (ranges->len, ==, 1);
    GstMediaSourceRange range = g_array_index (ranges, GstMediaSourceRange, 0);
    g_assert_cmpuint (range.end, >=, 2900 * GST_MSECOND);
    g_array_unref (ranges);
    g_free (data[i]);
  }
  gst_media_source_detach (source);
  for (guint i = 0; i < 2; i++)
    gst_object_unref (buffers[i]);
  gst_object_unref (src);
  gst_object_unref (source);
}

typedef struct {
  GMutex mutex;
  GCond condition;
  gboolean release;
  gint completed;
  GString *events;
} AbortReplacementEvents;

static void
replacement_start (GstSourceBuffer *buffer, AbortReplacementEvents *events)
{
  g_mutex_lock (&events->mutex);
  g_string_append_c (events->events, 'S');
  g_mutex_unlock (&events->mutex);
}

static void
replacement_update (GstSourceBuffer *buffer, AbortReplacementEvents *events)
{
  g_mutex_lock (&events->mutex);
  g_string_append_c (events->events, 'U');
  g_mutex_unlock (&events->mutex);
}

static void
replacement_abort (GstSourceBuffer *buffer, AbortReplacementEvents *events)
{
  g_mutex_lock (&events->mutex);
  g_string_append_c (events->events, 'A');
  g_mutex_unlock (&events->mutex);
}

static void
replacement_end (GstSourceBuffer *buffer, AbortReplacementEvents *events)
{
  g_mutex_lock (&events->mutex);
  // Keep the old end pending while the replacement has already been admitted.
  while (events->completed == 0 && !events->release)
    g_cond_wait (&events->condition, &events->mutex);
  g_string_append_c (events->events, 'E');
  g_atomic_int_inc (&events->completed);
  g_mutex_unlock (&events->mutex);
}

static void
abort_admits_replacement_before_old_end_dispatch (void)
{
  gchar *data = NULL;
  gsize length = 0;
  GError *error = NULL;
  g_assert_true (g_file_get_contents (g_getenv ("GENEZ_MSE_TEST_MEDIA"),
          &data, &length, &error));
  g_assert_no_error (error);
  GstMediaSource *source = gst_media_source_new ();
  GstMseSrc *src = g_object_new (GST_TYPE_MSE_SRC, NULL);
  gst_media_source_attach (source, src);
  GstSourceBuffer *buffer = gst_media_source_add_source_buffer (source,
      "video/webm;codecs=vp8", &error);
  g_assert_no_error (error);
  AbortReplacementEvents events = {0};
  g_mutex_init (&events.mutex);
  g_cond_init (&events.condition);
  events.events = g_string_new (NULL);
  g_signal_connect (buffer, "on-update-start", G_CALLBACK (replacement_start), &events);
  g_signal_connect (buffer, "on-update", G_CALLBACK (replacement_update), &events);
  g_signal_connect (buffer, "on-abort", G_CALLBACK (replacement_abort), &events);
  g_signal_connect (buffer, "on-update-end", G_CALLBACK (replacement_end), &events);
  GstBuffer *bytes = gst_buffer_new_allocate (NULL, 64, NULL);
  gst_buffer_fill (bytes, 0, data, 64);
  g_assert_true (gst_source_buffer_append_buffer (buffer, bytes, &error));
  g_assert_no_error (error);
  g_assert_true (gst_source_buffer_abort (buffer, &error));
  g_assert_no_error (error);
  g_assert_false (gst_source_buffer_get_updating (buffer));
  g_assert_cmpuint (gst_source_buffer_get_append_window_start (buffer), ==, 0);
  g_assert_cmpuint (gst_source_buffer_get_append_window_end (buffer), ==, GST_CLOCK_TIME_NONE);
  // Setters after abort must survive asynchronous parser cleanup.
  g_assert_true (gst_source_buffer_set_append_window_start (buffer,
          100 * GST_MSECOND, &error));
  g_assert_no_error (error);
  g_assert_true (gst_source_buffer_set_append_window_end (buffer,
          2900 * GST_MSECOND, &error));
  g_assert_no_error (error);
  g_assert_true (gst_source_buffer_set_timestamp_offset (buffer,
          500 * GST_MSECOND, &error));
  g_assert_no_error (error);
  bytes = gst_buffer_new_allocate (NULL, length, NULL);
  gst_buffer_fill (bytes, 0, data, length);
  g_assert_true (gst_source_buffer_append_buffer (buffer, bytes, &error));
  g_assert_no_error (error);
  g_mutex_lock (&events.mutex);
  events.release = TRUE;
  g_cond_signal (&events.condition);
  g_mutex_unlock (&events.mutex);
  wait_completed (buffer, &events.completed, 2);
  g_mutex_lock (&events.mutex);
  // Either the first append finished before abort, or it was cancelled. Both
  // have exactly one old end before the replacement start/update/end.
  g_assert_true (g_str_equal (events.events->str, "SAESUE") ||
      g_str_equal (events.events->str, "SUESUE"));
  g_mutex_unlock (&events.mutex);
  GArray *ranges = gst_source_buffer_get_buffered (buffer, &error);
  g_assert_no_error (error);
  g_assert_cmpuint (ranges->len, ==, 1);
  GstMediaSourceRange range = g_array_index (ranges, GstMediaSourceRange, 0);
  g_assert_cmpuint (range.start, ==, 500 * GST_MSECOND);
  g_assert_cmpuint (range.end, ==, 2900 * GST_MSECOND);
  g_array_unref (ranges);
  gst_media_source_detach (source);
  gst_object_unref (buffer);
  gst_object_unref (src);
  gst_object_unref (source);
  g_string_free (events.events, TRUE);
  g_cond_clear (&events.condition);
  g_mutex_clear (&events.mutex);
  g_free (data);
}

int main (int argc, char **argv)
{
  gst_init (&argc, &argv);
  g_test_init (&argc, &argv, NULL);
  g_test_add_func ("/mse/remove/partial-gop", partial_gop_is_removed_to_next_keyframe);
  g_test_add_func ("/mse/remove/reordered-dependencies", presentation_timestamps_remove_decode_dependents);
  g_test_add_func ("/mse/remove/public-updating-abort", public_remove_has_real_updating_and_events);
  g_test_add_func ("/mse/remove/real-webm-buffered", real_webm_append_and_remove_changes_buffered);
  g_test_add_func ("/mse/append/fragmented-two-source-buffers", two_source_buffers_accept_fragmented_video_and_audio);
  g_test_add_func ("/mse/abort/immediate-replacement-with-pending-old-end", abort_admits_replacement_before_old_end_dispatch);
  return g_test_run ();
}
