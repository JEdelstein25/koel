<?php

namespace App\Services\Integrations;

use App\Exceptions\MusicBrainzBusyException;
use Closure;
use Illuminate\Container\Attributes\Config;
use Illuminate\Container\Attributes\Singleton;
use Illuminate\Support\Facades\DB;
use Illuminate\Support\Sleep;

/**
 * Keeps every process of this installation — web requests, queue workers and commands alike — to one
 * MusicBrainz request per second, the rate MusicBrainz allows per IP address.
 *
 * The next free slot lives in the one row of the `musicbrainz_rate_limit` table, in microseconds since
 * the Unix epoch, because the Rust backend takes its slots from the same row while both backends call
 * MusicBrainz, and the two caches share neither values nor locks. A conditional UPDATE takes a slot
 * atomically on every database engine, so no mutex is needed.
 *
 * @link https://musicbrainz.org/doc/MusicBrainz_API/Rate_Limiting
 */
#[Singleton]
class MusicBrainzRateLimiter
{
    private const string TABLE = 'musicbrainz_rate_limit';
    private const float BACK_OFF_SECONDS = 30.0;
    private const float INLINE_WAIT_SECONDS = 3.0;

    private ?float $slotDeadline = null;

    public function __construct(
        #[Config('queue.default')]
        private readonly string $queueConnection = 'sync',
        private readonly float $requestIntervalSeconds = 1.0,
    ) {}

    /**
     * Whether a lookup that finds no free slot can be left to a queued job instead of the request.
     */
    public function canQueueLookups(): bool
    {
        return $this->queueConnection !== 'sync';
    }

    /**
     * Lets the requests made inside the callback wait for slots, all of them together for at most
     * the given number of seconds — so a job holding several lookups stays inside a worker's timeout.
     *
     * @template TResult
     *
     * @param Closure(): TResult $callback
     *
     * @return TResult
     */
    public function waitForRequestSlotsUpTo(float $seconds, Closure $callback): mixed
    {
        $previousDeadline = $this->slotDeadline;
        $this->slotDeadline = self::currentTimeInSeconds() + $seconds;

        try {
            return $callback();
        } finally {
            $this->slotDeadline = $previousDeadline;
        }
    }

    public function takeRequestSlot(): void
    {
        $deadline = $this->slotDeadline ?? (self::currentTimeInSeconds() + $this->resolveDefaultWaitSeconds());

        while (true) {
            $waitSeconds = $this->tryTakeRequestSlot();

            if ($waitSeconds === 0.0) {
                return;
            }

            throw_if((self::currentTimeInSeconds() + $waitSeconds) > $deadline, MusicBrainzBusyException::create());

            Sleep::usleep((int) ceil($waitSeconds * 1_000_000));
        }
    }

    public function backOff(): void
    {
        $backOffUntil = self::currentTimeInMicroseconds() + self::toMicroseconds(self::BACK_OFF_SECONDS);

        DB::table(self::TABLE)
            ->where('id', 1)
            ->where('next_slot_at', '<', $backOffUntil)
            ->update(['next_slot_at' => $backOffUntil]);
    }

    private function resolveDefaultWaitSeconds(): float
    {
        return $this->canQueueLookups() ? 0.0 : self::INLINE_WAIT_SECONDS;
    }

    /**
     * @return float 0 when the slot was taken, otherwise how long to wait before asking again
     */
    private function tryTakeRequestSlot(): float
    {
        $now = self::currentTimeInMicroseconds();

        $taken = DB::table(self::TABLE)
            ->where('id', 1)
            ->where('next_slot_at', '<=', $now)
            ->update(['next_slot_at' => $now + self::toMicroseconds($this->requestIntervalSeconds)]);

        if ($taken > 0) {
            return 0.0;
        }

        // A slot that's already free here means the UPDATE wrote the value the row had, which MySQL and
        // MariaDB count as no row changed: only a zero interval does that.
        $nextSlotAt = (int) DB::table(self::TABLE)->where('id', 1)->value('next_slot_at');

        return max($nextSlotAt - $now, 0) / 1_000_000;
    }

    private static function toMicroseconds(float $seconds): int
    {
        return (int) round($seconds * 1_000_000);
    }

    private static function currentTimeInMicroseconds(): int
    {
        return (int) now()->format('Uu');
    }

    private static function currentTimeInSeconds(): float
    {
        return (float) now()->format('U.u');
    }
}
