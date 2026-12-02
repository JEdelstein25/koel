<?php

/**
 * Writes what phanan/poddle (koel's podcast feed parser) makes of each feed fixture, which
 * rust/tests/it/podcast_feed.rs compares the Rust parser with byte for byte, and what PHP's date
 * parsing makes of a list of feed dates.
 *
 * Run it in the legacy app, so warnings become exceptions as they do in koel:
 *
 *     cd /home/user/workspace/koel-legacy
 *     php artisan tinker --execute="require '/home/user/workspace/repo/rust/tests/fixtures/podcast/generate.php';"
 *
 * For each feed it writes expected/<feed>/: channel.json ($channel->toJson()), categories.json and
 * metadata.json (what PodcastService stores in podcasts.categories and podcasts.metadata), or
 * channel.error when getChannel() throws; episodes.jsonl, one $episode->toJson() per line of
 * getEpisodes(ignoreInvalids: true); and feed.json, with the raw rss.channel.pubDate and
 * rss.channel.lastBuildDate values refreshPodcast reads and whether getEpisodes() without
 * ignoreInvalids throws.
 */

use Carbon\Carbon;
use PhanAn\Poddle\Poddle;

$root = realpath(__DIR__ . '/../../../..');
$feeds = [
    'podcast' => "$root/tests/fixtures/podcast.xml",
    'podcast-stale-pubdate' => "$root/tests/fixtures/podcast-stale-pubdate.xml",
    'podcast-with-unsafe-enclosures' => "$root/tests/fixtures/podcast-with-unsafe-enclosures.xml",
];

foreach (glob(__DIR__ . '/feeds/*.xml') as $path) {
    $feeds[basename($path, '.xml')] = $path;
}

$write = static function (string $path, string $content): void {
    file_put_contents($path, $content);
};

foreach ($feeds as $name => $path) {
    $directory = __DIR__ . "/expected/$name";
    @mkdir($directory, 0755, true);
    array_map(unlink(...), glob("$directory/*"));

    $poddle = Poddle::fromXml(file_get_contents($path));

    try {
        $channel = $poddle->getChannel();
        $write("$directory/channel.json", $channel->toJson() . "\n");
        $write("$directory/categories.json", $channel->categories->toJson() . "\n");
        $write("$directory/metadata.json", $channel->metadata->toJson() . "\n");
    } catch (Throwable $e) {
        $write("$directory/channel.error", $e::class . "\n");
    }

    try {
        $lines = [];

        foreach ($poddle->getEpisodes(true) as $episode) {
            $lines[] = $episode->toJson() . "\n";
        }

        $write("$directory/episodes.jsonl", implode('', $lines));
    } catch (Throwable $e) {
        $write("$directory/episodes.error", $e::class . "\n");
    }

    try {
        foreach ($poddle->getEpisodes() as $episode) {
            // Read every episode.
        }

        $strictFails = false;
    } catch (Throwable) {
        $strictFails = true;
    }

    $raw = static function (string $name) use ($poddle) {
        try {
            return ['value' => Poddle::fromXml($poddle->xml)->xmlReader->value($name)->first()];
        } catch (Throwable $e) {
            return ['error' => $e::class];
        }
    };

    $write("$directory/feed.json", json_encode([
        'pub_date' => $raw('rss.channel.pubDate'),
        'last_build_date' => $raw('rss.channel.lastBuildDate'),
        'strict_episodes_fail' => $strictFails,
    ])
        . "\n");
}

// Feed dates: what DateTime::createFromFormat(DATE_RFC2822) (episode pubDate) formats back to, and
// the Unix time of Carbon::parse() (the channel's pubDate and lastBuildDate in refreshPodcast),
// with the app's UTC default timezone.
$dates = array_filter(
    array_map('rtrim', file(__DIR__ . '/dates.txt')),
    static fn ($line) => $line !== '' && $line[0] !== '#',
);
$results = [];

foreach ($dates as $line) {
    $input = stripcslashes($line);
    $parsed = DateTime::createFromFormat(DATE_RFC2822, $input);

    try {
        $carbon = Carbon::parse($input, 'UTC')->getTimestamp();
    } catch (Throwable) {
        $carbon = null;
    }

    $results[] = [
        'input' => $input,
        'rfc2822' => $parsed ? $parsed->format(DATE_RFC2822) : null,
        'carbon' => $carbon,
    ];
}

file_put_contents(
    __DIR__ . '/expected/dates.json',
    json_encode($results, JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE) . "\n",
);

// The timezone abbreviations timelib knows, with the UTC offset in seconds that createFromFormat
// gives each (the first entry of its table for the name), as the Rust table they're looked up in.
$abbreviations = [];

foreach (array_keys(DateTimeZone::listAbbreviations()) as $abbreviation) {
    if (strlen($abbreviation) >= 6) {
        continue; // timelib only reads names shorter than six characters as abbreviations.
    }

    $parsed = DateTime::createFromFormat(DATE_RFC2822, "Mon, 01 Jan 2024 00:00:00 $abbreviation");

    if ($parsed && $parsed->getTimezone()->getLocation() === false) {
        $abbreviations[] = sprintf('    ("%s", %d),', $abbreviation, $parsed->getOffset());
    }
}

file_put_contents("$root/rust/src/helpers/timezone_abbreviations.rs", implode("\n", [
    '//! The timezone abbreviations PHP\'s date parser (timelib) knows, lowercased, with their UTC offset in',
    '//! seconds. Generated by rust/tests/fixtures/podcast/generate.php; don\'t edit.',
    '',
    'pub(crate) const TIMEZONE_ABBREVIATIONS: &[(&str, i32)] = &[',
    ...$abbreviations,
    '];',
    '',
]));
