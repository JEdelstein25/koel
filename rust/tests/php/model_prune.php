<?php

/**
 * The PHP half of tests/it/model_prune.rs. It boots the legacy koel app on the database that DB_*
 * in the environment names (a copy of the php-final fixture) from the legacy checkout it runs in.
 *
 * Usage:
 *   php model_prune.php <demo: 0|1> [option...]
 *     Runs `model:prune` with the options given, with koel.misc.demo (KOEL_DEMO) set as asked,
 *     and prints what the command printed.
 */

use Illuminate\Contracts\Console\Kernel;
use Symfony\Component\Console\Output\BufferedOutput;

[, $demo] = $argv;
$legacy = getcwd();

putenv('COLUMNS=80');
putenv('KOEL_DEMO=' . ($demo ? 'true' : 'false'));

require $legacy . '/vendor/autoload.php';
$app = require $legacy . '/bootstrap/app.php';
$kernel = $app->make(Kernel::class);
$kernel->bootstrap();

$parameters = [];
foreach (array_slice($argv, 2) as $option) {
    [$name, $value] = array_pad(explode('=', $option, 2), 2, true);
    $parameters[$name] = in_array($name, ['--model', '--except'], true)
        ? [...($parameters[$name] ?? []), $value]
        : $value;
}

$output = new BufferedOutput();
$kernel->call('model:prune', $parameters, $output);

echo $output->fetch();
