<?php

/**
 * The legacy app's side of the serializer check in tests/it/subsonic.rs, run inside the legacy
 * checkout. Reads a JSON list of payloads on stdin and prints, for each, what SubsonicResponse
 * sends in XML, JSON and JSONP (a valid and an invalid callback), ok and as an error: the
 * Content-Type and body. A non-empty JSON object becomes an associative array and an empty one a
 * stdClass, as koel's controllers build them.
 */

use App\Http\Responses\Subsonic\SubsonicResponse;
use Illuminate\Contracts\Console\Kernel;
use Illuminate\Http\Request;

require getcwd() . '/vendor/autoload.php';
$app = require getcwd() . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

$toPhp = static function (mixed $value) use (&$toPhp): mixed {
    if ($value instanceof stdClass) {
        $array = get_object_vars($value);

        return $array === [] ? new stdClass() : array_map($toPhp, $array);
    }

    return is_array($value) ? array_map($toPhp, $value) : $value;
};

$formats = [
    'xml' => [],
    'json' => ['f' => 'json'],
    'jsonp' => ['f' => 'jsonp', 'callback' => 'cb.handlers[0]'],
    'jsonp-invalid' => ['f' => 'jsonp', 'callback' => 'alert(1)'],
];

$out = [];

foreach (json_decode(stream_get_contents(STDIN)) as $payload) {
    $case = [];

    foreach ($formats as $name => $query) {
        foreach ([
            'ok' => SubsonicResponse::ok((array) $toPhp($payload)),
            'error' => SubsonicResponse::error(42, 'Nope & <no>'),
        ] as $kind => $response) {
            $request = Request::create('/rest/ping.view', 'GET', $query);
            $sent = $response->toResponse($request)->prepare($request);
            $case["$name/$kind"] = [$sent->headers->get('Content-Type'), $sent->getContent()];
        }
    }

    $out[] = $case;
}

echo json_encode($out);
