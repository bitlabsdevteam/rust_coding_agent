use std::sync::{Arc, Mutex};
use std::thread;

fn main() {
    // This example is intentionally small and heavily commented.
    //
    // Goal of the example:
    // 1. Show a Rust `for` loop.
    // 2. Show a common meaning of "sync" in Rust: synchronization with `std::sync`.
    // 3. Keep everything self-contained so it can live safely in `examples/` without
    //    changing the main application code.

    // `Vec<i32>` will hold values produced by multiple worker threads.
    //
    // A plain `Vec<i32>` cannot be shared and mutated safely across threads by itself.
    // To do that safely, we wrap it in two standard-library synchronization types:
    //
    // - `Mutex<Vec<i32>>` gives us mutual exclusion, meaning only one thread can
    //   access the vector at a time while the lock is held.
    // - `Arc<...>` is an atomically reference-counted smart pointer that lets
    //   several threads own the same shared data.
    //
    // Together, `Arc<Mutex<Vec<i32>>>` is a standard Rust pattern for shared,
    // synchronized mutable state.
    let shared_numbers = Arc::new(Mutex::new(Vec::new()));

    // We keep the `JoinHandle`s returned by `thread::spawn` so the main thread
    // can wait for every worker to finish before reading the final result.
    let mut handles = Vec::new();

    // This is the requested `for` loop.
    //
    // It iterates over the numbers 0 through 4 and starts one worker thread per
    // value. Each worker will push its own `worker_id` into the shared vector.
    for worker_id in 0..5 {
        // `Arc::clone` does not clone the underlying vector.
        //
        // Instead, it creates another smart-pointer handle to the same shared
        // allocation and increments the reference count so the new thread can own
        // a copy of the handle safely.
        let numbers_for_thread = Arc::clone(&shared_numbers);

        // `move` transfers ownership of `numbers_for_thread` and `worker_id` into
        // the thread closure so the spawned thread can use them independently.
        let handle = thread::spawn(move || {
            // Lock the mutex before touching the vector.
            //
            // This is the synchronization step: if another thread is already using
            // the vector, this line blocks until the lock becomes available.
            // That blocking behavior is what keeps the shared mutation safe.
            let mut numbers = numbers_for_thread
                .lock()
                .expect("mutex should not be poisoned while workers are pushing values");

            // While the mutex guard is held, this thread has exclusive mutable
            // access to the vector. No other thread can modify it at the same time.
            numbers.push(worker_id);

            // This message helps illustrate that multiple threads ran, even though
            // their exact execution order is not guaranteed.
            println!("worker {worker_id} pushed its id into the shared vector");

            // When `numbers` goes out of scope at the end of this closure, the
            // mutex lock is released automatically. Rust uses scope-based resource
            // management, so there is no manual unlock call here.
        });

        // Save the join handle so we can synchronize with the worker later.
        handles.push(handle);
    }

    // This second `for` loop waits for every worker thread to finish.
    //
    // `join()` is another synchronization point: the main thread pauses until the
    // specific worker has completed its work. By the time this loop is done, all
    // pushes into the shared vector must already be complete.
    for handle in handles {
        handle
            .join()
            .expect("worker thread should finish without panicking");
    }

    // Now that all worker threads have joined, it is safe to read the final state.
    // We still lock the mutex because the data is protected by `Mutex`, and all
    // access must go through that lock.
    let final_numbers = shared_numbers
        .lock()
        .expect("mutex should not be poisoned after all workers have finished");

    // The order may differ between runs because thread scheduling is not strictly
    // deterministic, but the vector should contain the values 0 through 4.
    println!("Final shared data: {:?}", *final_numbers);
}
