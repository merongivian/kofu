// ffmpeg and ffprobe for the Rust side (crates/core/src/ffrun.rs), over
// FFmpegKit: iOS doesn't let apps start programs, so the same arguments run
// inside the app. Runs are asynchronous; Rust polls kotoba_ff_state.

#import <Foundation/Foundation.h>
#import <ffmpegkit/FFmpegKit.h>
#import <ffmpegkit/FFprobeKit.h>
#import <ffmpegkit/FFmpegKitConfig.h>

static const int32_t KOTOBA_FF_RUNNING = -1000;

// Exit codes of finished runs, by id (tiny; kept for the app's lifetime).
static NSMutableDictionary<NSNumber *, NSNumber *> *finished;
static NSObject *lock;

static void setup(void) {
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        finished = [NSMutableDictionary dictionary];
        lock = [NSObject new];
    });
}

static void append(NSString *path, NSString *text) {
    if (path.length == 0 || text.length == 0) return;
    NSData *data = [text dataUsingEncoding:NSUTF8StringEncoding];
    NSFileHandle *file = [NSFileHandle fileHandleForWritingAtPath:path];
    if (!file) {
        [data writeToFile:path atomically:NO];
        return;
    }
    [file seekToEndOfFile];
    [file writeData:data];
    [file closeFile];
}

static void finish(id<Session> session, NSString *logPath, NSString *outPath, BOOL probe) {
    NSString *text = [session getAllLogsAsStringWithTimeout:2000] ?: @"";
    if (probe) {
        [[text dataUsingEncoding:NSUTF8StringEncoding] writeToFile:outPath atomically:NO];
    }
    append(logPath, text);
    ReturnCode *code = [session getReturnCode];
    int value = code ? [code getValue] : 1;
    @synchronized(lock) {
        finished[@([session getSessionId])] = @(value);
    }
}

int64_t kotoba_ff_start(int32_t tool, const char *args_json, const char *log_path, const char *out_path) {
    setup();
    NSData *json = [NSData dataWithBytes:args_json length:strlen(args_json)];
    NSArray *arguments = [NSJSONSerialization JSONObjectWithData:json options:0 error:nil];
    if (![arguments isKindOfClass:[NSArray class]]) return -1;
    NSString *logPath = [NSString stringWithUTF8String:log_path];
    NSString *outPath = [NSString stringWithUTF8String:out_path];
    id<Session> session;
    if (tool == 1) {
        session = [FFprobeKit executeWithArgumentsAsync:arguments
                                   withCompleteCallback:^(FFprobeSession *done) { finish(done, logPath, outPath, YES); }];
    } else {
        session = [FFmpegKit executeWithArgumentsAsync:arguments
                                  withCompleteCallback:^(FFmpegSession *done) { finish(done, logPath, outPath, NO); }];
    }
    return session ? [session getSessionId] : -1;
}

int32_t kotoba_ff_state(int64_t run_id) {
    @synchronized(lock) {
        NSNumber *code = finished[@(run_id)];
        return code ? code.intValue : KOTOBA_FF_RUNNING;
    }
}

void kotoba_ff_cancel(int64_t run_id) {
    [FFmpegKit cancel:(long)run_id];
}
