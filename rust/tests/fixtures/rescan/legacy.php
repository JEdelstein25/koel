<?php

/**
 * The legacy app's side of tests/it/rescan.rs, run inside the legacy checkout against the test's
 * database.
 *
 *   php legacy.php scan <media dir> <image dir>   Scans <media dir> with `koel:scan --force`,
 *                                                 storing images in <image dir>.
 *   php legacy.php dump                           Prints the songs table and the audit count.
 */

use App\Models\Setting;
use Illuminate\Contracts\Console\Kernel;
use Illuminate\Support\Facades\Artisan;
use Illuminate\Support\Facades\DB;
use Illuminate\Support\Facades\Storage;

require getcwd() . '/vendor/autoload.php';
$app = require getcwd() . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

if ($argv[1] === 'scan') {
    config(['filesystems.disks.images.root' => $argv[3]]);
    Storage::forgetDisk('images');
    Setting::set('media_path', $argv[2]);
    Artisan::call('koel:scan', ['--force' => true]);

    exit();
}

echo
    json_encode([
        'songs' => DB::table('songs')->orderBy('id')->get(),
        'audits' => DB::table('audits')->count(),
    ], JSON_PRESERVE_ZERO_FRACTION | JSON_PRETTY_PRINT)
;
