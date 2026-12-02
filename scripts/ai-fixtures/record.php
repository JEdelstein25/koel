<?php

/**
 * Records what laravel/ai v0.7.0 sends to each lab koel offers for agent prompts with two tools,
 * against faked HTTP answers, into tests/fixtures/ai/<api>/<lab>.json: chat-completions (DeepSeek,
 * Groq, Mistral, OpenRouter), responses (OpenAI, xAI), anthropic, and gemini. The Rust gateway
 * tests (rust/tests/ai.rs) replay the same answers and compare the requests with these.
 *
 * Each fixture has a tool-call exchange followed by the final answer (`exchange`), the tool loop's
 * step cap (`step_cap`), a call to a tool the agent doesn't have (`unknown_tool`), a prompt with
 * the WebSearch provider tool (`web_search`, or `web_search_error` for the labs that refuse it),
 * Anthropic's pause_turn resume (`pause_turn`), and the errors each lab's answers raise (`errors`).
 *
 * Usage, from the repository root: php scripts/ai-fixtures/record.php [legacy checkout]
 * (default /home/user/workspace/koel-legacy). Needs PHP and the legacy app's vendor directory.
 */

namespace AiFixtures;

use Illuminate\Contracts\JsonSchema\JsonSchema;
use Illuminate\Http\Client\Request as HttpRequest;
use Illuminate\Support\Facades\Http;
use Laravel\Ai\Attributes\Temperature;
use Laravel\Ai\Attributes\UseCheapestModel;
use Laravel\Ai\Contracts\Agent;
use Laravel\Ai\Contracts\Conversational;
use Laravel\Ai\Contracts\HasTools;
use Laravel\Ai\Contracts\Tool;
use Laravel\Ai\Exceptions\AiException;
use Laravel\Ai\Messages\AssistantMessage;
use Laravel\Ai\Messages\ToolResultMessage;
use Laravel\Ai\Messages\UserMessage;
use Laravel\Ai\Promptable;
use Laravel\Ai\Providers\Tools\WebSearch;
use Laravel\Ai\Responses\Data\ToolCall;
use Laravel\Ai\Responses\Data\ToolResult;
use Laravel\Ai\Responses\TextResponse;
use Laravel\Ai\Tools\Request;

$legacy = $argv[1] ?? '/home/user/workspace/koel-legacy';
$fixtures = dirname(__DIR__, 2) . '/tests/fixtures/ai';

require "$legacy/vendor/autoload.php";
$app = require "$legacy/bootstrap/app.php";
$app->make(\Illuminate\Contracts\Console\Kernel::class)->bootstrap();

class LookupArtist implements Tool
{
    public function description(): string
    {
        return 'Look up an artist in the library. Use it for "who is" questions.';
    }

    public function schema(JsonSchema $schema): array
    {
        return [
            'artist' => $schema->string()->description('The artist name, such as AC/DC')->required(),
            'limit' => $schema->integer()->description('How many albums to list')->min(1)->max(10),
        ];
    }

    public function handle(Request $request): string
    {
        return "Artist: {$request['artist']} — \"albums\": {$request['limit']}";
    }
}

class GetTime implements Tool
{
    public function description(): string
    {
        return 'Tell the current time.';
    }

    public function schema(JsonSchema $schema): array
    {
        return [];
    }

    public function handle(Request $request): string
    {
        return '12:00';
    }
}

#[UseCheapestModel]
#[Temperature(0)]
class FixtureAgent implements Agent, Conversational, HasTools
{
    use Promptable;

    public bool $webSearch = false;

    public function instructions(): string
    {
        return "You are a test assistant.\nAnswer in Markdown.";
    }

    /**
     * A previous turn with one tool call, as the conversation store reloads it: the call keeps the
     * reasoning an OpenAI model gave with it.
     */
    public function messages(): iterable
    {
        $call = new ToolCall('call_0', 'GetTime', [], 'call_0', 'rs_0', [
            ['type' => 'summary_text', 'text' => 'Check the clock.'],
        ]);

        return [
            new UserMessage('What time is it?'),
            new AssistantMessage('', collect([$call])),
            new ToolResultMessage(collect([new ToolResult('call_0', 'GetTime', [], '11:00', 'call_0')])),
            new AssistantMessage('It is 11:00.'),
        ];
    }

    public function tools(): iterable
    {
        return [new LookupArtist(), new GetTime(), ...($this->webSearch ? [new WebSearch()] : [])];
    }
}

/** Forget earlier fakes and recorded requests. */
function freshHttp(): void
{
    app()->instance(\Illuminate\Http\Client\Factory::class, new \Illuminate\Http\Client\Factory());
    Http::clearResolvedInstances();
}

const HEADERS = [
    'authorization',
    'x-api-key',
    'anthropic-version',
    'anthropic-beta',
    'x-goog-api-key',
    'content-type',
    'accept',
];

/**
 * Prompt the agent against these answers, one per request, and record each request.
 *
 * @return array{0: array, 1: ?TextResponse, 2: ?array}
 */
function exchange(string $lab, FixtureAgent $agent, string $prompt, array $answers): array
{
    freshHttp();
    Http::fake(['*' => Http::sequence(array_map(static fn ($a) => Http::response($a), $answers))]);
    Http::preventStrayRequests();

    $response = null;
    $error = null;

    try {
        $response = $agent->prompt($prompt, provider: $lab);
    } catch (\Throwable $e) {
        $error = ['class' => $e::class, 'message' => $e->getMessage()];
    }

    $exchange = [];

    foreach (Http::recorded() as $i => [$request]) {
        /** @var HttpRequest $request */
        $exchange[] = [
            'request' => [
                'method' => $request->method(),
                'url' => $request->url(),
                'headers' => array_combine(HEADERS, array_map(
                    static fn ($h) => $request->header($h)[0] ?? null,
                    HEADERS,
                )),
                'body' => json_decode($request->body()),
            ],
            'response' => $answers[$i],
        ];
    }

    return [$exchange, $response, $error];
}

/** What the response carries that the conversation store keeps. */
function outcome(TextResponse $response): array
{
    return [
        'text' => $response->text,
        'tool_calls' => $response->toolCalls->values()->toArray(),
        'tool_results' => $response->toolResults->map(static fn (ToolResult $r) => [
            'id' => $r->id,
            'name' => $r->name,
            'arguments' => $r->arguments,
            'result' => $r->result,
        ])->all(),
        'usage' => $response->usage->toArray(),
        'meta' => $response->meta->toArray(),
        'steps' => count($response->steps),
    ];
}

/** The answers each lab's API gives, as the lab's API documents them. */
abstract class Api
{
    public function __construct(
        public string $model,
    ) {}

    /** Calls LookupArtist with non-ASCII and slashes in its arguments, and GetTime without any. */
    abstract public function toolCalls(): array;

    abstract public function text(string $text): array;

    /** Calls a tool the agent doesn't have. */
    abstract public function unknownTool(): array;

    /** An answer after the lab searched the web, with the sources it cites. */
    public function webSearch(): array
    {
        return $this->text('Here are the lyrics of Hoppípolla.');
    }

    /** Errors in answers the lab sends with a 200. */
    abstract public function errorBodies(): array;
}

class ChatCompletions extends Api
{
    public function __construct(
        string $model,
        public string $lab,
    ) {
        parent::__construct($model);
    }

    private function completion(array $message, string $finishReason): array
    {
        return [
            'id' => 'chatcmpl-fixture',
            'object' => 'chat.completion',
            'created' => 1764633600,
            'model' => $this->model,
            'choices' => [[
                'index' => 0,
                'message' => ['role' => 'assistant', ...$message],
                'finish_reason' => $finishReason,
            ]],
            'usage' => ['prompt_tokens' => 120, 'completion_tokens' => 30, 'total_tokens' => 150],
        ];
    }

    public function toolCalls(): array
    {
        return $this->completion([
            'content' => null,
            ...(
                $this->lab === 'deepseek' ? ['reasoning_content' => 'The user asks about Sigur Rós and the time.'] : []
            ),
            'tool_calls' => [
                [
                    'id' => 'call_1',
                    'type' => 'function',
                    'function' => ['name' => 'LookupArtist', 'arguments' => '{"artist":"Sigur Rós / Jónsi","limit":3}'],
                ],
                ['id' => 'call_2', 'type' => 'function', 'function' => ['name' => 'GetTime', 'arguments' => '{}']],
            ],
        ], 'tool_calls');
    }

    public function text(string $text): array
    {
        return $this->completion(['content' => $text], 'stop');
    }

    public function unknownTool(): array
    {
        return $this->completion([
            'content' => null,
            'tool_calls' => [
                ['id' => 'call_9', 'type' => 'function', 'function' => ['name' => 'Unknown', 'arguments' => '{"x":1}']],
            ],
        ], 'tool_calls');
    }

    public function errorBodies(): array
    {
        return [['error' => ['type' => 'invalid_request_error', 'message' => 'Bad tools']], []];
    }
}

/** OpenAI's and xAI's Responses API. */
class Responses extends Api
{
    private function response(string $id, array $output, array $extra = []): array
    {
        return [
            'id' => $id,
            'object' => 'response',
            'created_at' => 1764633600,
            'status' => 'completed',
            'model' => $this->model,
            'output' => $output,
            'usage' => [
                'input_tokens' => 120,
                'input_tokens_details' => ['cached_tokens' => 20],
                'output_tokens' => 30,
                'output_tokens_details' => ['reasoning_tokens' => 10],
                'total_tokens' => 150,
            ],
            ...$extra,
        ];
    }

    private function message(string $text, array $annotations = []): array
    {
        return [
            'type' => 'message',
            'id' => 'msg_1',
            'status' => 'completed',
            'role' => 'assistant',
            'content' => [['type' => 'output_text', 'text' => $text, 'annotations' => $annotations]],
        ];
    }

    public function toolCalls(): array
    {
        return $this->response('resp_1', [
            [
                'type' => 'reasoning',
                'id' => 'rs_1',
                'summary' => [['type' => 'summary_text', 'text' => 'Look up the band.']],
            ],
            [
                'type' => 'function_call',
                'id' => 'fc_1',
                'call_id' => 'call_1',
                'name' => 'LookupArtist',
                'arguments' => '{"artist":"Sigur Rós / Jónsi","limit":3}',
                'status' => 'completed',
            ],
            [
                'type' => 'function_call',
                'id' => 'fc_2',
                'call_id' => 'call_2',
                'name' => 'GetTime',
                'arguments' => '{}',
                'status' => 'completed',
            ],
        ]);
    }

    public function text(string $text): array
    {
        return $this->response('resp_2', [$this->message($text)]);
    }

    public function unknownTool(): array
    {
        return $this->response('resp_9', [[
            'type' => 'function_call',
            'id' => 'fc_9',
            'call_id' => 'call_9',
            'name' => 'Unknown',
            'arguments' => '{"x":1}',
            'status' => 'completed',
        ]]);
    }

    public function webSearch(): array
    {
        $text = 'Here are the lyrics of Hoppípolla.';

        return $this->response('resp_3', [
            [
                'type' => 'web_search_call',
                'id' => 'ws_1',
                'status' => 'completed',
                'action' => ['type' => 'search', 'query' => 'Hoppípolla lyrics'],
            ],
            $this->message($text, [
                [
                    'type' => 'url_citation',
                    'url' => 'https://lyrics.example/hoppipolla',
                    'title' => 'Hoppípolla – Sigur Rós',
                    'start_index' => 0,
                    'end_index' => 9,
                ],
                ['type' => 'file_citation', 'file_id' => 'file_1', 'index' => 3],
                ['type' => 'url_citation', 'url' => 'https://band.example/'],
            ]),
        ]);
    }

    public function errorBodies(): array
    {
        return [
            ['error' => ['type' => 'invalid_request_error', 'message' => 'Bad input']],
            ['id' => 'resp_x', 'status' => 'failed', 'error' => ['code' => 'server_error', 'message' => 'Boom']],
            ['id' => 'resp_x', 'status' => 'failed', 'error' => null],
            [],
        ];
    }
}

class Anthropic extends Api
{
    private function message(array $content, string $stopReason): array
    {
        return [
            'id' => 'msg_fixture',
            'type' => 'message',
            'role' => 'assistant',
            'model' => $this->model,
            'content' => $content,
            'stop_reason' => $stopReason,
            'stop_sequence' => null,
            'usage' => [
                'input_tokens' => 120,
                'cache_creation_input_tokens' => 5,
                'cache_read_input_tokens' => 7,
                'output_tokens' => 30,
            ],
        ];
    }

    public function toolCalls(): array
    {
        return $this->message([
            ['type' => 'text', 'text' => 'Let me check.'],
            [
                'type' => 'tool_use',
                'id' => 'toolu_1',
                'name' => 'LookupArtist',
                'input' => ['artist' => 'Sigur Rós / Jónsi', 'limit' => 3],
            ],
            ['type' => 'tool_use', 'id' => 'toolu_2', 'name' => 'GetTime', 'input' => (object) []],
        ], 'tool_use');
    }

    public function text(string $text): array
    {
        return $this->message([['type' => 'text', 'text' => $text]], 'end_turn');
    }

    public function unknownTool(): array
    {
        return $this->message([
            ['type' => 'tool_use', 'id' => 'toolu_9', 'name' => 'Unknown', 'input' => ['x' => 1]],
        ], 'tool_use');
    }

    private function search(): array
    {
        return [
            [
                'type' => 'server_tool_use',
                'id' => 'srvtoolu_1',
                'name' => 'web_search',
                'input' => ['query' => 'Hoppípolla lyrics'],
            ],
            [
                'type' => 'web_search_tool_result',
                'tool_use_id' => 'srvtoolu_1',
                'content' => [
                    [
                        'type' => 'web_search_result',
                        'url' => 'https://lyrics.example/hoppipolla',
                        'title' => 'Hoppípolla – Sigur Rós',
                        'encrypted_content' => 'ZW5jcnlwdGVk',
                        'page_age' => null,
                    ],
                    [
                        'type' => 'web_search_result',
                        'url' => 'https://band.example/',
                        'title' => 'Sigur Rós',
                        'encrypted_content' => 'ZW5jcnlwdGVk',
                        'page_age' => 'April 1, 2025',
                    ],
                ],
            ],
        ];
    }

    public function webSearch(): array
    {
        return $this->message([
            ...$this->search(),
            ['type' => 'text', 'text' => 'Here are the lyrics ', 'citations' => null],
            [
                'type' => 'text',
                'text' => 'of Hoppípolla.',
                'citations' => [
                    [
                        'type' => 'web_search_result_location',
                        'url' => 'https://band.example/',
                        'title' => 'Sigur Rós',
                        'encrypted_index' => 'aW5kZXg=',
                        'cited_text' => 'Hoppípolla',
                    ],
                    [
                        'type' => 'web_search_result_location',
                        'url' => 'https://wiki.example/hoppipolla',
                        'title' => null,
                        'encrypted_index' => 'aW5kZXg=',
                        'cited_text' => 'Hoppípolla',
                    ],
                ],
            ],
        ], 'end_turn');
    }

    /** A long turn the server paused after a search, for the client to send back. */
    public function paused(): array
    {
        return $this->message($this->search(), 'pause_turn');
    }

    public function errorBodies(): array
    {
        return [['type' => 'error', 'error' => ['type' => 'overloaded_error', 'message' => 'Overloaded']], []];
    }
}

class Gemini extends Api
{
    private function response(array $parts, array $extra = []): array
    {
        return [
            'candidates' => [[
                'content' => ['role' => 'model', 'parts' => $parts],
                'finishReason' => 'STOP',
                'index' => 0,
                ...$extra,
            ]],
            'usageMetadata' => [
                'promptTokenCount' => 120,
                'cachedContentTokenCount' => 20,
                'candidatesTokenCount' => 30,
                'thoughtsTokenCount' => 12,
                'totalTokenCount' => 162,
            ],
            'modelVersion' => "$this->model-001",
            'responseId' => 'resp-fixture',
        ];
    }

    /** A thought, a call without an ID (laravel/ai makes one up), and a call with one. */
    public function toolCalls(): array
    {
        return $this->response([
            ['text' => 'The user wants the band and the time.', 'thought' => true],
            [
                'functionCall' => ['name' => 'LookupArtist', 'args' => ['artist' => 'Sigur Rós / Jónsi', 'limit' => 3]],
                'thoughtSignature' => 'c2lnbmF0dXJl',
            ],
            ['functionCall' => ['id' => 'fc-2', 'name' => 'GetTime', 'args' => (object) []]],
        ]);
    }

    public function text(string $text): array
    {
        return $this->response([['text' => 'Sigur Rós is an Icelandic band. '], ['text' => 'It is 12:00.']]);
    }

    public function unknownTool(): array
    {
        return $this->response([['functionCall' => ['name' => 'Unknown', 'args' => ['x' => 1]]]]);
    }

    public function webSearch(): array
    {
        return $this->response([['text' => 'Here are the lyrics of Hoppípolla.']], [
            'groundingMetadata' => [
                'webSearchQueries' => ['Hoppípolla lyrics'],
                'groundingChunks' => [
                    ['web' => ['uri' => 'https://lyrics.example/hoppipolla', 'title' => 'lyrics.example']],
                    ['web' => ['uri' => 'https://band.example/', 'title' => 'band.example']],
                    ['web' => ['uri' => 'https://unused.example/', 'title' => 'unused.example']],
                ],
                'groundingSupports' => [
                    ['segment' => ['startIndex' => 0, 'endIndex' => 9], 'groundingChunkIndices' => [1]],
                    ['segment' => ['startIndex' => 10, 'endIndex' => 20], 'groundingChunkIndices' => [1, 0]],
                ],
            ],
        ]);
    }

    public function errorBodies(): array
    {
        return [['error' => ['code' => 400, 'message' => 'API key not valid', 'status' => 'INVALID_ARGUMENT']], []];
    }
}

$labs = [
    'deepseek' => 'chat-completions',
    'groq' => 'chat-completions',
    'mistral' => 'chat-completions',
    'openrouter' => 'chat-completions',
    'openai' => 'responses',
    'xai' => 'responses',
    'anthropic' => 'anthropic',
    'gemini' => 'gemini',
];

$prompt = 'Who is Sigur Rós, and what time is it?';
$final = 'Sigur Rós is an Icelandic band. It is 12:00.';

foreach ($labs as $lab => $apiName) {
    config(["ai.providers.$lab.key" => "test-key-$lab"]);
    $model = app(\Laravel\Ai\AiManager::class)->textProvider($lab)->cheapestTextModel();

    $api = match ($apiName) {
        'chat-completions' => new ChatCompletions($model, $lab),
        'responses' => new Responses($model),
        'anthropic' => new Anthropic($model),
        'gemini' => new Gemini($model),
    };

    // A tool-call answer, then the final text.
    [$exchange, $response] = exchange($lab, new FixtureAgent(), $prompt, [$api->toolCalls(), $api->text($final)]);

    // The tool loop's cap: with two tools, round(2 * 1.5) = 3, though the model keeps asking for
    // tools.
    $answers = array_fill(0, 6, $api->toolCalls());
    [$capped, $cappedResponse] = exchange($lab, new FixtureAgent(), $prompt, $answers);

    [$unknown, $unknownResponse] = exchange($lab, new FixtureAgent(), $prompt, [
        $api->unknownTool(),
        $api->text($final),
    ]);

    $searching = new FixtureAgent();
    $searching->webSearch = true;
    [$webSearch, $webSearchResponse, $webSearchError] = exchange(
        $lab,
        $searching,
        'Lyrics of Hoppípolla?',
        [$api->webSearch()],
    );

    $fixture = [
        'lab' => $lab,
        'model' => $model,
        'key' => "test-key-$lab",
        'prompt' => $prompt,
        'exchange' => $exchange,
        ...outcome($response),
        'step_cap' => [
            'requests' => count($capped),
            'steps' => count($cappedResponse->steps),
            'text' => $cappedResponse->text,
        ],
        'unknown_tool' => ['exchange' => $unknown, ...outcome($unknownResponse)],
    ];

    if ($webSearchError) {
        $fixture['web_search_error'] = $webSearchError;
    } else {
        $fixture['web_search'] = [
            'prompt' => 'Lyrics of Hoppípolla?',
            'exchange' => $webSearch,
            ...outcome($webSearchResponse),
        ];
    }

    if ($api instanceof Anthropic) {
        [$paused, $pausedResponse] = exchange(
            $lab,
            $searching,
            'Lyrics of Hoppípolla?',
            [$api->paused(), $api->webSearch()],
        );
        $fixture['pause_turn'] = [
            'prompt' => 'Lyrics of Hoppípolla?',
            'exchange' => $paused,
            ...outcome($pausedResponse),
        ];

        // pause_turn resumes up to 5 steps without #[MaxSteps], whatever the tools.
        [$pausedCap, $pausedCapResponse] = exchange($lab, $searching, 'Lyrics?', array_fill(0, 8, $api->paused()));
        $fixture['pause_turn']['cap'] = ['requests' => count($pausedCap), 'steps' => count($pausedCapResponse->steps)];
    }

    // What each answer raises: errors in a 200 answer, then failed statuses.
    $errors = [];
    $failures = [
        ...array_map(static fn ($body) => [200, $body], $api->errorBodies()),
        [200, 'not json'],
        [429, []],
        [402, []],
        [503, []],
        [529, []],
        [401, ['error' => ['message' => 'Bad key']]],
        [
            400,
            [
                'type' => 'error',
                'error' => ['type' => 'invalid_request_error', 'message' => 'Your credit balance is too low'],
            ],
        ],
    ];

    foreach ($failures as [$status, $body]) {
        freshHttp();
        Http::fake(['*' => Http::response($body, $status)]);

        try {
            (new FixtureAgent())->prompt('Hello', provider: $lab);
            $error = null;
        } catch (\Throwable $e) {
            $error = [
                'ai_exception' => $e instanceof AiException,
                'message' => $e instanceof AiException ? $e->getMessage() : null,
            ];
        }

        $errors[] = ['status' => $status, 'body' => $body, 'error' => $error];
    }

    $fixture['errors'] = $errors;

    $out = "$fixtures/$apiName";

    if (!is_dir($out)) {
        mkdir($out, 0o755, true);
    }

    file_put_contents(
        "$out/$lab.json",
        json_encode($fixture, JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE) . "\n",
    );

    echo
        "$lab: "
            . count($exchange)
            . ' requests, step cap '
            . count($capped)
            . ', unknown tool '
            . count($unknown)
            . "\n"
    ;
}
