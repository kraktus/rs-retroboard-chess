diesel::table! {
    failures (id) {
        id -> Integer,
        month -> Text,
        game_id -> Text,
        fen -> Text,
        details -> Text,
    }
}

diesel::table! {
    progress (month) {
        month -> Text,
        games_done -> BigInt,
        positions -> BigInt,
        unmoves -> BigInt,
        castling_skipped -> BigInt,
        failures -> BigInt,
        completed -> Bool,
        updated_at -> Text,
    }
}

diesel::allow_tables_to_appear_in_same_query!(failures, progress);
