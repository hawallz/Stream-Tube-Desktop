package com.streamtube.app.data

import com.streamtube.app.data.db.AppDatabase
import com.streamtube.app.data.db.FeedVideo
import com.streamtube.app.data.model.ContentItem
import com.streamtube.app.data.model.VideoItem
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withPermit
import java.util.concurrent.atomic.AtomicInteger

/**
 * Builds the subscription feed locally from each channel's RSS feed, and the personal
 * "For you" Home from videos related to recent history and searches, mixed with new uploads.
 */
class FeedRepository(
    private val db: AppDatabase,
    private val yt: YouTubeRepository,
) {
    val feed: Flow<List<VideoItem>> = combine(db.feed().feed(), db.subscriptions().all()) { feed, subs ->
        val avatars = subs.associate { it.channelUrl to it.avatar }
        feed.map { it.toVideo(avatars[it.channelUrl]) }
    }

    /** When the feed was last refreshed in this process, so tabs don't refetch on every visit. */
    @Volatile var lastRefresh = 0L

    /** Refreshes every subscribed channel, [parallel] at a time. Returns the number that failed. */
    suspend fun refresh(onProgress: (done: Int, total: Int) -> Unit = { _, _ -> }): Int = coroutineScope {
        val subs = db.subscriptions().list()
        val gate = Semaphore(8)
        val done = AtomicInteger()
        val failed = AtomicInteger()
        onProgress(0, subs.size)
        subs.map { sub ->
            async {
                gate.withPermit {
                    runCatching { yt.channelFeed(sub.channelUrl) }
                        .onSuccess { items ->
                            db.feed().upsert(items.map {
                                FeedVideo(it.id, sub.channelUrl, sub.name, it.title, it.thumbnail, it.durationSec,
                                    it.viewCount, it.uploadedAt ?: 0L, it.isShort)
                            })
                        }
                        .onFailure { failed.incrementAndGet() }
                    onProgress(done.incrementAndGet(), subs.size)
                }
            }
        }.awaitAll()
        db.feed().pruneOlderThan(System.currentTimeMillis() - 120L * 86_400_000)
        lastRefresh = System.currentTimeMillis()
        failed.get()
    }

    /**
     * "For you": related videos of the last few watched videos, interleaved with uploads
     * from the last two weeks of subscriptions, without videos already watched.
     */
    suspend fun forYou(): List<ContentItem> = coroutineScope {
        val history = db.history().recent(40)
        val watched = history.map { it.videoId }.toSet()
        val seeds = history.filter { !it.isShort }.take(6)
        val related = seeds.map { seed ->
            async { runCatching { yt.video(seed.videoId).related }.getOrDefault(emptyList()) }
        }.awaitAll()
        val avatars = db.subscriptions().list().associate { it.channelUrl to it.avatar }
        val fresh = db.feed().latest(60)
            .filter { it.uploadedAt > System.currentTimeMillis() - 14L * 86_400_000 }
            .map { it.toVideo(avatars[it.channelUrl]) }
        val pools = (related + listOf(fresh)).map { it.filterIsInstance<VideoItem>().filter { v -> v.id !in watched }.toMutableList() }
        val out = LinkedHashMap<String, ContentItem>()
        var progressed = true
        while (progressed) {
            progressed = false
            for (p in pools) {
                if (p.isNotEmpty()) {
                    val v = p.removeAt(0)
                    out.putIfAbsent(v.id, v)
                    progressed = true
                }
            }
        }
        out.values.toList()
    }

    companion object {
        fun hasPersonalData(historyCount: Int, subsCount: Int) = historyCount > 0 || subsCount > 0
    }
}

