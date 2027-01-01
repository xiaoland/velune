#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <spawn.h>
#include <sys/event.h>
#include <sys/wait.h>
#include <unistd.h>

extern char **environ;

static volatile sig_atomic_t stopping;

static void request_stop(int signal_number) {
    (void)signal_number;
    stopping = 1;
}

static int child_result(int status) {
    if (WIFEXITED(status)) {
        return WEXITSTATUS(status);
    }
    return WIFSIGNALED(status) ? 128 + WTERMSIG(status) : 1;
}

static int wait_event(int queue) {
    struct kevent event;
    int count;
    do {
        count = kevent(queue, NULL, 0, &event, 1, NULL);
    } while (count < 0 && errno == EINTR);
    return count > 0 ? event.filter : 0;
}

static int reap(pid_t child) {
    int status;
    pid_t result;
    do {
        result = waitpid(child, &status, 0);
    } while (result < 0 && errno == EINTR);
    return result == child ? child_result(status) : 1;
}

int main(int argc, char **argv) {
    if (argc < 2) {
        return 2;
    }
    struct sigaction action = {.sa_handler = request_stop};
    sigemptyset(&action.sa_mask);
    if (sigaction(SIGTERM, &action, NULL) != 0 ||
        sigaction(SIGINT, &action, NULL) != 0) {
        return 2;
    }
    int queue = kqueue();
    if (queue < 0 || fcntl(queue, F_SETFD, FD_CLOEXEC) < 0) {
        return 2;
    }
    struct kevent owner[3];
    EV_SET(&owner[0], STDIN_FILENO, EVFILT_READ, EV_ADD | EV_ONESHOT, 0, 0, NULL);
    EV_SET(&owner[1], SIGTERM, EVFILT_SIGNAL, EV_ADD | EV_ONESHOT, 0, 0, NULL);
    EV_SET(&owner[2], SIGINT, EVFILT_SIGNAL, EV_ADD | EV_ONESHOT, 0, 0, NULL);
    if (kevent(queue, owner, 3, NULL, 0, NULL) < 0) {
        return 2;
    }
    posix_spawn_file_actions_t files;
    if (posix_spawn_file_actions_init(&files) != 0) {
        return 2;
    }
    int error = posix_spawn_file_actions_addopen(&files, STDIN_FILENO, "/dev/null", O_RDONLY, 0);
    pid_t child = 0;
    if (error == 0 && !stopping) {
        error = posix_spawn(&child, argv[1], &files, NULL, argv + 1, environ);
    }
    posix_spawn_file_actions_destroy(&files);
    if (error != 0 || child <= 0) {
        return 2;
    }

    struct kevent watch;
    EV_SET(&watch, child, EVFILT_PROC, EV_ADD | EV_ONESHOT, NOTE_EXIT, 0, NULL);
    if (kevent(queue, &watch, 1, NULL, 0, NULL) < 0) {
        if (errno == ESRCH) {
            int result = reap(child);
            return stopping ? 0 : result;
        }
        kill(child, SIGKILL);
        reap(child);
        return 1;
    }
    if (!stopping && wait_event(queue) == EVFILT_PROC) {
        int result = reap(child);
        return stopping ? 0 : result;
    }

    kill(child, SIGTERM);
    EV_SET(&watch, 0, EVFILT_TIMER, EV_ADD | EV_ONESHOT, 0, 2000, NULL);
    if (kevent(queue, &watch, 1, NULL, 0, NULL) == 0) {
        int event;
        while ((event = wait_event(queue)) == EVFILT_READ || event == EVFILT_SIGNAL) {}
        if (event == EVFILT_PROC) {
            reap(child);
            return 0;
        }
    }
    kill(child, SIGKILL);
    reap(child);
    return 0;
}
