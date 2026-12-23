#pragma once
#include "common.hpp"
#include <condition_variable>
#include <exception>
#include <iostream>
#include <mutex>
#include <optional>
#include <stdexcept>
#include <thread>

namespace katwalk {
using kat::Json;
using kat::write_json;
namespace fs = std::filesystem;

// The filesystem is not the real-time transport. Coalesce display snapshots
// on a separate thread, preserving the latest final state on shutdown.
class StatePublisher {
  public:
    explicit StatePublisher(fs::path path) : path_(std::move(path)), worker_([this] { run(); }) {}

    ~StatePublisher() {
        try {
            stop();
        } catch (const std::exception& error) {
            std::cerr << "HUD state publisher shutdown: " << error.what() << '\n';
        } catch (...) {
            std::cerr << "HUD state publisher shutdown: unknown failure\n";
        }
    }

    void stop() {
        {
            std::lock_guard lock(mutex_);
            stopping_ = true;
        }

        wake_.notify_one();

        if (worker_.joinable())
            worker_.join();

        if (failure_ && !failure_reported_) {
            failure_reported_ = true;
            std::rethrow_exception(failure_);
        }
    }

    void submit(const Json& state) {
        std::lock_guard lock(mutex_);

        if (failure_)
            std::rethrow_exception(failure_);

        if (stopping_)
            throw std::runtime_error("HUD state publisher is stopped");

        pending_ = state;
        wake_.notify_one();
    }

  private:
    void run() noexcept {
        std::unique_lock lock(mutex_);

        try {
            for (;;) {
                wake_.wait(lock, [&] { return stopping_ || pending_.has_value(); });

                if (!pending_)
                    return;

                auto state = std::move(*pending_);
                pending_.reset();
                lock.unlock();

                try {
                    write_json(path_, state);
                } catch (...) {
                    lock.lock();
                    failure_ = std::current_exception();

                    return;
                }

                lock.lock();

                if (stopping_ && !pending_)
                    return;
            }
        } catch (...) {
            if (!lock.owns_lock())
                lock.lock();

            failure_ = std::current_exception();
        }
    }

    fs::path path_;
    std::mutex mutex_;
    std::condition_variable wake_;
    std::optional<Json> pending_;
    bool stopping_ = false;
    std::exception_ptr failure_;
    bool failure_reported_ = false;
    std::jthread worker_;
};

} // namespace katwalk
