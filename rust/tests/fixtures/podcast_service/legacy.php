<?php

/**
 * The legacy app's side of tests/it/podcast_service.rs, run inside the legacy checkout against the
 * test's database.
 *
 *   php legacy.php subscribe <email> <url>=<feed file>...
 *                          Subscribes the user to each feed through PodcastService::addPodcast,
 *                          answering the fetches with the files in order. Every host but an IP
 *                          literal counts as public, as the Rust test's resolver has it.
 *   php legacy.php dump    Prints the podcasts, subscriptions and episodes, keyed by URL and
 *                          email instead of generated ids, with generated times as set or not.
 */

use App\Models\User;
use App\Services\Network\Network;
use App\Services\Podcast\PodcastService;
use GuzzleHttp\Client;
use GuzzleHttp\Handler\MockHandler;
use GuzzleHttp\HandlerStack;
use GuzzleHttp\Psr7\Response;
use Illuminate\Contracts\Console\Kernel;
use Illuminate\Support\Facades\DB;
use Psr\Http\Client\ClientInterface;

require getcwd() . '/vendor/autoload.php';
$app = require getcwd() . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

echo
    json_encode(match ($argv[1]) {
        'subscribe' => subscribe($argv[2], array_slice($argv, 3)),
        'dump' => dump(),
    })
;

/** @param array<string> $feeds */
function subscribe(string $email, array $feeds): array
{
    app()->instance(Network::class, new class extends Network {
        public function isSafeUrl(string $url): bool
        {
            $host = trim((string) parse_url($url, PHP_URL_HOST), '[]');

            return filter_var($host, FILTER_VALIDATE_IP) ? parent::isSafeUrl($url) : str_starts_with($url, 'http');
        }
    });

    $user = User::query()->where('email', $email)->firstOrFail();
    $ids = [];

    foreach ($feeds as $feed) {
        [$url, $file] = explode('=', $feed, 2);
        $handler = HandlerStack::create(new MockHandler([new Response(200, [], file_get_contents($file))]));
        app()->instance(ClientInterface::class, new Client(['handler' => $handler]));
        app()->forgetInstance(PodcastService::class);

        $ids[] = app(PodcastService::class)->addPodcast($url, $user)->id;
    }

    return $ids;
}

function dump(): array
{
    $set = static fn (mixed $value): bool => $value !== null;
    $recent = static fn (?string $time): ?string => $time !== null && abs(time() - strtotime("$time UTC")) < 600
        ? 'recent'
        : $time;
    $emails = DB::table('users')->pluck('email', 'id');
    $urls = DB::table('podcasts')->pluck('url', 'id');

    return [
        'podcasts' => DB::table('podcasts')
            ->orderBy('url')
            ->get()
            ->map(static fn (object $row): array => [
                ...array_diff_key((array) $row, array_flip(['id', 'created_at', 'updated_at', 'last_synced_at'])),
                'added_by' => $emails[$row->added_by] ?? null,
                'created_at' => $set($row->created_at),
                'updated_at' => $set($row->updated_at),
                'last_synced_at' => $set($row->last_synced_at),
            ]),
        'podcast_user' => DB::table('podcast_user')
            ->get()
            ->map(static fn (object $row): array => [
                'podcast' => $urls[$row->podcast_id],
                'user' => $emails[$row->user_id],
                'state' => $row->state,
                'created_at' => $set($row->created_at),
                'updated_at' => $set($row->updated_at),
            ])
            ->sortBy(['podcast', 'user'])
            ->values(),
        'songs' => DB::table('songs')
            ->whereNotNull('podcast_id')
            ->get()
            ->map(static fn (object $row): array => [
                ...array_diff_key((array) $row, array_flip(['id', 'podcast_id', 'mtime'])),
                // An episode without a pubDate is stamped with the time it was stored.
                'created_at' => $recent($row->created_at),
                'updated_at' => $recent($row->updated_at),
                'podcast' => $urls[$row->podcast_id],
                'id_is_uuid' => (bool) preg_match(
                    '/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/',
                    $row->id,
                ),
                'mtime_is_recent' => abs(time() - (int) $row->mtime) < 600,
            ])
            ->sortBy(['podcast', 'episode_guid', 'path'])
            ->values(),
    ];
}
