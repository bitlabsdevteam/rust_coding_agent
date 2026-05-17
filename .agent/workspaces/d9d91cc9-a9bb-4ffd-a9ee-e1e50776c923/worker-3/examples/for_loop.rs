// This example demonstrates a simple Rust `for` loop that runs synchronously.
//
// In this context, "synchronous" means the program executes one statement at a
// time, in order, from top to bottom. There is no `async`, no background task,
// and no concurrency involved. Each line finishes before the next line begins.

fn main() {
    // `main` is the entry point of the program. Because this is a normal
    // `fn main()` and not `async fn main()`, execution is straightforward and
    // sequential. Rust will start here, run each statement in order, and then
    // exit when this function returns.

    // Print a short message before the loop starts so it is obvious when the
    // program begins its work. `println!` writes text to standard output and
    // completes before the next statement runs.
    println!("Starting a synchronous for-loop example...");

    // Create an inclusive range of integers from 1 through 5.
    //
    // `1..=5` means:
    // - start at 1
    // - include every integer after that
    // - stop at 5, including 5 itself
    //
    // This range will be consumed by the `for` loop below, yielding one value
    // at a time in ascending order.
    let numbers = 1..=5;

    // Start the `for` loop. On each iteration, Rust takes the next value from
    // `numbers` and binds it to the loop variable `number`.
    //
    // The execution is synchronous and predictable:
    // 1. Get the next value from the range.
    // 2. Run the loop body using that value.
    // 3. Repeat until there are no more values.
    // 4. Continue to the statement after the loop.
    for number in numbers {
        // This line runs once per iteration. Because the range is `1..=5`, the
        // body will execute exactly five times with these values:
        // 1, 2, 3, 4, and 5.
        //
        // The formatted string inserts the current value of `number` into the
        // output so you can see each step happen in order.
        println!("Current number: {number}");

        // There is intentionally no asynchronous work here. The program does
        // not move ahead to the next iteration until this iteration's body has
        // completed. That is what makes the flow synchronous.
    }

    // This final message is printed only after the loop has finished all of its
    // iterations. Seeing this line last confirms the normal top-to-bottom flow
    // of synchronous execution.
    println!("The synchronous for loop has finished.");
}
