// This example demonstrates a simple, fully synchronous Rust program.
//
// The goal is to show how a `for` loop works in Rust using only the
// standard library. There is no async runtime, no background task, and
// no concurrency here—execution happens step by step from top to bottom.
//
// Because this file lives in the `examples/` directory, Cargo can treat it
// as a standalone example program. You can run it with:
//
//     cargo run --example for_loop
//
// That makes it a good place for small, focused learning snippets.

fn main() {
    // Print a short introduction so the output is easy to understand when
    // someone runs the example from the command line.
    println!("Starting a synchronous Rust for-loop example...");

    // Create a mutable variable that will hold a running total.
    //
    // `mut` is required because we will update this value inside the loop.
    // The variable starts at 0 before any iteration has happened.
    let mut sum = 0;

    // This `for` loop iterates over the range `1..=5`.
    //
    // Important details:
    // - `1..=5` means "from 1 through 5, inclusive".
    // - On each pass through the loop, the current value is assigned to
    //   the `number` variable.
    // - The loop runs synchronously, which means each iteration completes
    //   before the next one begins.
    for number in 1..=5 {
        // Add the current number to the running total.
        //
        // After each iteration, `sum` grows larger as we accumulate the
        // values produced by the range.
        sum += number;

        // Print both the current loop value and the updated total so the
        // behavior is visible and easy to follow.
        println!("Number: {number}, running sum: {sum}");
    }

    // After the loop finishes, execution continues here.
    //
    // At this point, every value in the range has been processed exactly
    // once, and `sum` contains the final result of 1 + 2 + 3 + 4 + 5.
    println!("Finished. Final sum: {sum}");
}
