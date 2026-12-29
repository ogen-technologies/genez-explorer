/* SPDX-License-Identifier: LGPL-2.1-or-later */
#include <gst/gst.h>
#include <gst/mse/gstmediasource.h>
#include <gst/mse/gstmediasource-private.h>

/* Required by GENEZ's runtime loader. Upstream has the same public API but
 * remove() is a no-op; only this reviewed native implementation advertises 1.
 */
GST_API_EXPORT guint
genez_gst_mse_patch_version (void)
{
  return 1;
}

GST_API_EXPORT gboolean
genez_gst_media_source_reopen (GstMediaSource * source)
{
  g_return_val_if_fail (GST_IS_MEDIA_SOURCE (source), FALSE);
  GST_OBJECT_LOCK (source);
  /* The private opener is also used by SourceBuffer's append path. Its state
   * transition is protected here so DOM duration/addSourceBuffer can reopen
   * an ended source without submitting dummy media bytes. */
  gboolean open = source->ready_state != GST_MEDIA_SOURCE_READY_STATE_CLOSED;
  if (open)
    gst_media_source_open (source);
  GST_OBJECT_UNLOCK (source);
  return open;
}
