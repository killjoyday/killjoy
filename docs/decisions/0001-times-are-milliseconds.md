# Times are integer milliseconds

The spec draft showed ISO 8601 strings. The wire format uses integer milliseconds since the Unix epoch instead.

Delays in the rule model are compared constantly, in Rust, TypeScript and Kotlin. Integers compare the same way everywhere and can't be malformed. Time zones matter only to schedules and day boundaries, and each rule states its own zone.
