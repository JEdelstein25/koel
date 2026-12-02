<?php

/**
 * The PHP half of tests/it/model_prune.rs. It runs `php artisan model:prune` in the legacy
 * checkout it runs in, on the database that DB_* in the environment names (a copy of the
 * php-final fixture), so the output is artisan's own, uncaught exceptions included.
 *
 * Usage:
 *   php model_prune.php <demo: 0|1> [option...]
 *     Runs `model:prune` with the options given, with KOEL_DEMO set as asked, and prints what
 *     the command printed on stdout, then its exit code as `[exit N]`.
 */

[, $demo] = $argv;

putenv('COLUMNS=80');
putenv('KOEL_DEMO=' . ($demo ? 'true' : 'false'));

$command = implode(' ', array_map(escapeshellarg(...), ['php', 'artisan', 'model:prune', ...array_slice($argv, 2)]));
passthru($command, $code);

echo "[exit $code]";
