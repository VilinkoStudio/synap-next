#ifndef SYNAP_NATIVE_H
#define SYNAP_NATIVE_H

#ifdef __cplusplus
extern "C" {
#endif

typedef struct SynapSession SynapSession;
typedef struct MainWatch MainWatch;

/* All strings are NUL-terminated UTF-8. Each JSON result (including errors)
 * belongs to the caller. Release it exactly once with synap_free. */
char *synap_engine_version(void);
char *synap_preview(const char *source);
char *synap_open(const char *path, SynapSession **out);
char *synap_request(const SynapSession *session, const char *request);
void synap_free(char *response);

/* Subscribe before reading the initial page. Wait on one worker thread.
 * data is { "root": ... } after a change or null on cancellation/close.
 * Cancel can interrupt a wait. Release the watch after that wait returns. */
MainWatch *synap_watch(const SynapSession *session);
char *synap_wait(const MainWatch *handle);
void synap_cancel_watch(const MainWatch *handle);
void synap_unwatch(MainWatch *handle);

/* After all requests finish, close each successfully opened session once. */
void synap_close(SynapSession *session);

#ifdef __cplusplus
}
#endif

#endif
