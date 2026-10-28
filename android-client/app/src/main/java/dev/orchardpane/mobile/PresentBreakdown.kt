package dev.orchardpane.mobile

/**
 * Deconstruction of the video present stage (present_us = scheduled_hold + vsync_hold + panel_render).
 *
 * - scheduledHoldUs: deliberate delay in VideoDecoder for playout clock / jitter buffer (targetNs - readyNs).
 * - vsyncHoldUs: alignment remainder to display vsync grid (releaseNs - maxOf(targetNs, readyNs)).
 * - panelRenderUs: SurfaceFlinger composition and hardware display scanout (renderedNs - releaseNs).
 */
data class PresentBreakdown(
    val scheduledHoldUs: Long,
    val vsyncHoldUs: Long,
    val panelRenderUs: Long,
    val totalPresentUs: Long,
) {
    companion object {
        fun calculate(
            readyNs: Long,
            targetNs: Long,
            releaseNs: Long,
            renderedNs: Long,
        ): PresentBreakdown {
            val totalPresentUs = maxOf(0L, (renderedNs - readyNs) / 1000L)
            val schedHoldUs = maxOf(0L, (targetNs - readyNs) / 1000L)
            val vsyncHoldUs = maxOf(0L, (releaseNs - maxOf(targetNs, readyNs)) / 1000L)
            val panelRenderUs = maxOf(0L, (renderedNs - releaseNs) / 1000L)
            return PresentBreakdown(
                scheduledHoldUs = schedHoldUs,
                vsyncHoldUs = vsyncHoldUs,
                panelRenderUs = panelRenderUs,
                totalPresentUs = totalPresentUs,
            )
        }
    }
}
