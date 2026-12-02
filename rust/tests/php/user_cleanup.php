<?php

/**
 * The PHP half of tests/podcast_radio_cleanup.rs: boots the legacy koel app on the database that
 * DB_* in the environment names and runs the radio and podcast steps of UserObserver::deleting for
 * one user, with a sync queue, so the DeletePodcastIfNoSubscribers listener runs inline.
 *
 * Usage:
 *   php user_cleanup.php <legacy-koel-path> <user email>
 */

use App\Models\User;
use App\Services\Podcast\PodcastService;
use App\Services\RadioService;
use Illuminate\Contracts\Console\Kernel;

[, $legacy, $email] = $argv;

require $legacy . '/vendor/autoload.php';
$app = require $legacy . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

$user = User::query()->where('email', $email)->firstOrFail();

app(RadioService::class)->deleteRadioStationsByUser($user);
app(PodcastService::class)->unsubscribeUserFromAllPodcasts($user);
