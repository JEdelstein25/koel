<?php

use Illuminate\Database\Migrations\Migration;
use Illuminate\Database\Schema\Blueprint;
use Illuminate\Support\Facades\DB;
use Illuminate\Support\Facades\Schema;

/**
 * The one row the PHP and Rust MusicBrainz rate limiters share: when the next request may go out, in
 * microseconds since the Unix epoch. The Rust migration of the same name creates the same table; both
 * record that name in the shared `migrations` table, so whichever backend migrates second skips it.
 */
return new class extends Migration {
    public function up(): void
    {
        Schema::create('musicbrainz_rate_limit', static function (Blueprint $table): void {
            $table->tinyInteger('id')->primary();
            $table->bigInteger('next_slot_at');
        });

        DB::table('musicbrainz_rate_limit')->insert(['id' => 1, 'next_slot_at' => 0]);
    }
};
