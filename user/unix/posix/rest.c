// The rest: `ftok`, loading libraries, locks of a single Thread, semaphores, and addresses.
//
// Nothing here starts a second Thread. What needs one is missing in Hyle until M17.

#include "check.h"
#include <arpa/inet.h>
#include <dlfcn.h>
#include <netdb.h>
#include <pthread.h>
#include <semaphore.h>
#include <sys/ipc.h>
#include <threads.h>

static void keys(void) {
    CHECK_IS(make_file("a", ""), 0);
    CHECK_IS(make_file("b", ""), 0);
    key_t one = ftok("a", 1);
    CHECK(one != -1);
    CHECK_IS(ftok("a", 1), one);
    CHECK(ftok("a", 2) != one);
    CHECK(ftok("b", 1) != one);
    CHECK_ERRNO(ftok("missing", 1), ENOENT);
}

static struct timespec in_a_moment(void) {
    struct timespec t;
    clock_gettime(CLOCK_REALTIME, &t);
    t.tv_nsec += 50000000;
    if (t.tv_nsec >= 1000000000) t.tv_sec++, t.tv_nsec -= 1000000000;
    return t;
}

static void locks(void) {
    pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER, twice, careful;
    pthread_mutexattr_t kind;
    CHECK_IS(pthread_mutex_lock(&lock), 0);
    CHECK_IS(pthread_mutex_trylock(&lock), EBUSY);
    struct timespec t = in_a_moment();
    double before = now();
    CHECK_IS(pthread_mutex_timedlock(&lock, &t), ETIMEDOUT);
    CHECK_TIME(now() - before, 0.04, 1.0);
    CHECK_IS(pthread_mutex_unlock(&lock), 0);
    CHECK_IS(pthread_mutex_destroy(&lock), 0);

    CHECK_IS(pthread_mutexattr_init(&kind), 0);
    CHECK_IS(pthread_mutexattr_settype(&kind, PTHREAD_MUTEX_RECURSIVE), 0);
    CHECK_IS(pthread_mutex_init(&twice, &kind), 0);
    CHECK_IS(pthread_mutex_lock(&twice), 0);
    CHECK_IS(pthread_mutex_lock(&twice), 0);
    CHECK_IS(pthread_mutex_unlock(&twice), 0);
    CHECK_IS(pthread_mutex_unlock(&twice), 0);
    CHECK_IS(pthread_mutex_unlock(&twice), EPERM);
    CHECK_IS(pthread_mutexattr_settype(&kind, PTHREAD_MUTEX_ERRORCHECK), 0);
    CHECK_IS(pthread_mutex_init(&careful, &kind), 0);
    CHECK_IS(pthread_mutex_lock(&careful), 0);
    CHECK_IS(pthread_mutex_lock(&careful), EDEADLK);
    CHECK_IS(pthread_mutex_unlock(&careful), 0);

    pthread_rwlock_t shared = PTHREAD_RWLOCK_INITIALIZER;
    CHECK_IS(pthread_rwlock_rdlock(&shared), 0);
    CHECK_IS(pthread_rwlock_tryrdlock(&shared), 0);
    CHECK_IS(pthread_rwlock_trywrlock(&shared), EBUSY);
    t = in_a_moment();
    CHECK_IS(pthread_rwlock_timedwrlock(&shared, &t), ETIMEDOUT);
    CHECK_IS(pthread_rwlock_unlock(&shared), 0);
    CHECK_IS(pthread_rwlock_unlock(&shared), 0);
    CHECK_IS(pthread_rwlock_wrlock(&shared), 0);
    CHECK_IS(pthread_rwlock_unlock(&shared), 0);

    pthread_spinlock_t spin;
    CHECK_IS(pthread_spin_init(&spin, PTHREAD_PROCESS_PRIVATE), 0);
    CHECK_IS(pthread_spin_lock(&spin), 0);
    CHECK_IS(pthread_spin_trylock(&spin), EBUSY);
    CHECK_IS(pthread_spin_unlock(&spin), 0);

    pthread_barrier_t barrier;
    CHECK_IS(pthread_barrier_init(&barrier, NULL, 1), 0);
    CHECK_IS(pthread_barrier_wait(&barrier), PTHREAD_BARRIER_SERIAL_THREAD);
    CHECK_IS(pthread_barrier_destroy(&barrier), 0);
}

static void waiting_with_a_limit(void) {
    pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
    pthread_cond_t condition = PTHREAD_COND_INITIALIZER;
    CHECK_IS(pthread_cond_signal(&condition), 0);
    CHECK_IS(pthread_cond_broadcast(&condition), 0);
    CHECK_IS(pthread_mutex_lock(&lock), 0);
    struct timespec t = in_a_moment();
    double before = now();
    CHECK_IS(pthread_cond_timedwait(&condition, &lock, &t), ETIMEDOUT);
    CHECK_TIME(now() - before, 0.04, 1.0);
    CHECK_IS(pthread_mutex_unlock(&lock), 0);

    sem_t semaphore;
    int value = -1;
    CHECK_IS(sem_init(&semaphore, 0, 1), 0);
    CHECK_IS(sem_wait(&semaphore), 0);
    CHECK_ERRNO(sem_trywait(&semaphore), EAGAIN);
    t = in_a_moment();
    CHECK_ERRNO(sem_timedwait(&semaphore, &t), ETIMEDOUT);
    CHECK_IS(sem_post(&semaphore), 0);
    CHECK_IS(sem_getvalue(&semaphore, &value), 0);
    CHECK_IS(value, 1);
    CHECK_IS(sem_trywait(&semaphore), 0);
    CHECK_IS(sem_destroy(&semaphore), 0);
}

static int calls;
static void call(void) { calls++; }
static void cleaned(void *argument) { calls += *(int *)argument; }

static char forks[8];
static void before_fork(void) { strcat(forks, "b"); }
static void in_the_parent(void) { strcat(forks, "p"); }
static void in_the_child(void) { strcat(forks, "c"); }

static void one_thread(void) {
    pthread_once_t once = PTHREAD_ONCE_INIT;
    pthread_key_t key;
    CHECK_IS(pthread_once(&once, call), 0);
    CHECK_IS(pthread_once(&once, call), 0);
    CHECK_IS(calls, 1);
    CHECK(pthread_equal(pthread_self(), pthread_self()));
    CHECK_IS(pthread_key_create(&key, NULL), 0);
    CHECK(pthread_getspecific(key) == NULL);
    CHECK_IS(pthread_setspecific(key, &calls), 0);
    CHECK(pthread_getspecific(key) == &calls);
    CHECK_IS(pthread_key_delete(key), 0);
    int old, ten = 10;
    CHECK_IS(pthread_setcancelstate(PTHREAD_CANCEL_DISABLE, &old), 0);
    CHECK_IS(old, PTHREAD_CANCEL_ENABLE);
    pthread_testcancel();
    pthread_cleanup_push(cleaned, &ten);
    pthread_cleanup_pop(1);
    CHECK_IS(calls, 11);

    sigset_t set, got;
    sigemptyset(&set);
    sigaddset(&set, SIGUSR1);
    CHECK_IS(pthread_sigmask(SIG_BLOCK, &set, NULL), 0);
    CHECK_IS(pthread_sigmask(99, &set, NULL), EINVAL);
    CHECK_IS(pthread_kill(pthread_self(), 0), 0);
    CHECK_IS(pthread_kill(pthread_self(), SIGUSR1), 0);
    CHECK_IS(sigpending(&got), 0);
    CHECK(sigismember(&got, SIGUSR1) == 1);

    CHECK_IS(pthread_atfork(before_fork, in_the_parent, in_the_child), 0);
    pid_t pid = child();
    if (pid == 0) {
        // Its only Thread can use locks and `malloc` as before.
        void *volatile memory = malloc(1000);
        _exit(strcmp(forks, "bc") == 0 && memory != NULL ? 0 : 1);
    }
    CHECK_IS(end_of(pid), 0);
    CHECK(strcmp(forks, "bp") == 0);
}

// The same with the names of the C standard.
static void threads_of_c(void) {
    mtx_t lock;
    cnd_t condition;
    tss_t key;
    once_flag once = ONCE_FLAG_INIT;
    struct timespec t = {0, 20000000}, later;
    calls = 0;
    call_once(&once, call);
    call_once(&once, call);
    CHECK_IS(calls, 1);
    CHECK_IS(mtx_init(&lock, mtx_timed), thrd_success);
    CHECK_IS(mtx_lock(&lock), thrd_success);
    CHECK_IS(mtx_trylock(&lock), thrd_busy);
    later = in_a_moment();
    CHECK_IS(mtx_timedlock(&lock, &later), thrd_timedout);
    CHECK_IS(cnd_init(&condition), thrd_success);
    later = in_a_moment();
    CHECK_IS(cnd_timedwait(&condition, &lock, &later), thrd_timedout);
    CHECK_IS(mtx_unlock(&lock), thrd_success);
    CHECK_IS(tss_create(&key, NULL), thrd_success);
    CHECK_IS(tss_set(key, &key), thrd_success);
    CHECK(tss_get(key) == &key);
    CHECK(thrd_equal(thrd_current(), thrd_current()));
    double before = now();
    CHECK_IS(thrd_sleep(&t, NULL), 0);
    CHECK_TIME(now() - before, 0.0199, 0.5);
    thrd_yield();
    mtx_destroy(&lock);
    cnd_destroy(&condition);
    tss_delete(key);
}

static void libraries(void) {
    CHECK(dlopen("/surely/not/there.so", RTLD_NOW) == NULL);
    CHECK(dlerror() != NULL);
    CHECK(dlerror() == NULL);
}

static void addresses(void) {
    unsigned char bytes[16];
    char text[64];
    struct addrinfo hints, *found = NULL;
    CHECK(htons(0x1234) == 0x3412 && ntohl(htonl(77)) == 77);
    CHECK_IS(inet_pton(AF_INET, "192.0.2.7", bytes), 1);
    CHECK(inet_ntop(AF_INET, bytes, text, sizeof text) != NULL && strcmp(text, "192.0.2.7") == 0);
    CHECK_IS(inet_pton(AF_INET6, "::1", bytes), 1);
    CHECK(memcmp(bytes, &in6addr_loopback, 16) == 0);
    memset(&hints, 0, sizeof hints);
    hints.ai_flags = AI_NUMERICHOST | AI_NUMERICSERV;
    hints.ai_family = AF_INET;
    hints.ai_socktype = SOCK_STREAM;
    CHECK_IS(getaddrinfo("127.0.0.1", "80", &hints, &found), 0);
    NEED(found != NULL);
    CHECK_IS(getnameinfo(found->ai_addr, found->ai_addrlen, text, sizeof text, NULL, 0, NI_NUMERICHOST), 0);
    CHECK(strcmp(text, "127.0.0.1") == 0);
    freeaddrinfo(found);
    CHECK_IS(getaddrinfo("no number", "80", &hints, &found), EAI_NONAME);
}

int main(int argc, char **argv) {
    START("rest");
    enter_folder("/tmp");
    RUN_IN_FOLDER(keys);
    RUN(locks);
    RUN(waiting_with_a_limit);
    RUN(one_thread);
    RUN(threads_of_c);
    RUN(libraries);
    RUN(addresses);
    return END();
}
