// Downloads that go on with the phone locked or the app in the background
// (or closed): iOS's background URL session does them, and wakes the app when
// one finishes (desktop/src-tauri/src/vn.rs). Each download has an id and a
// destination; progress and the outcome come back through two callbacks.

#import <UIKit/UIKit.h>
#import <AVFoundation/AVFoundation.h>
#import <objc/runtime.h>
#include <stdint.h>

typedef void (*kotoba_bg_progress_fn)(const char *id, int64_t received, int64_t total);
typedef void (*kotoba_bg_done_fn)(const char *id, const char *path, const char *error);

static kotoba_bg_progress_fn kotobaProgress = NULL;
static kotoba_bg_done_fn kotobaDone = NULL;
static NSString *const KotobaSessionId = @"com.kotoba.player.downloads";

@interface KotobaDownloads : NSObject <NSURLSessionDownloadDelegate>
@property(nonatomic, strong) NSURLSession *session;
/// iOS's "events handled" signal, when it relaunched the app for them.
@property(nonatomic, copy) void (^finishEvents)(void);
/// Where each finished task's file was moved, until it completes.
@property(nonatomic, strong) NSMutableDictionary<NSNumber *, NSString *> *moved;
@end

@implementation KotobaDownloads

+ (instancetype)shared {
    static KotobaDownloads *shared;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        shared = [KotobaDownloads new];
        shared.moved = [NSMutableDictionary new];
        NSURLSessionConfiguration *config = [NSURLSessionConfiguration backgroundSessionConfigurationWithIdentifier:KotobaSessionId];
        config.sessionSendsLaunchEvents = YES;
        config.discretionary = NO;
        shared.session = [NSURLSession sessionWithConfiguration:config delegate:shared delegateQueue:nil];
    });
    return shared;
}

/// "id\ndestination", kept on the task (it survives the app being closed).
static NSArray<NSString *> *KotobaTaskInfo(NSURLSessionTask *task) {
    NSArray<NSString *> *parts = [task.taskDescription componentsSeparatedByString:@"\n"];
    return parts.count == 2 ? parts : nil;
}

- (void)URLSession:(NSURLSession *)session downloadTask:(NSURLSessionDownloadTask *)task didWriteData:(int64_t)written totalBytesWritten:(int64_t)received totalBytesExpectedToWrite:(int64_t)total {
    NSArray<NSString *> *info = KotobaTaskInfo(task);
    if (info && kotobaProgress) kotobaProgress(info[0].UTF8String, received, total);
}

- (void)URLSession:(NSURLSession *)session downloadTask:(NSURLSessionDownloadTask *)task didFinishDownloadingToURL:(NSURL *)location {
    // The file is only there during this call: move it now.
    NSArray<NSString *> *info = KotobaTaskInfo(task);
    if (!info) return;
    NSInteger status = [task.response isKindOfClass:NSHTTPURLResponse.class] ? ((NSHTTPURLResponse *)task.response).statusCode : 200;
    if (status >= 400) return;
    NSFileManager *files = NSFileManager.defaultManager;
    NSURL *destination = [NSURL fileURLWithPath:info[1]];
    [files createDirectoryAtURL:destination.URLByDeletingLastPathComponent withIntermediateDirectories:YES attributes:nil error:nil];
    [files removeItemAtURL:destination error:nil];
    if ([files moveItemAtURL:location toURL:destination error:nil]) {
        @synchronized(self.moved) { self.moved[@(task.taskIdentifier)] = info[1]; }
    }
}

- (void)URLSession:(NSURLSession *)session task:(NSURLSessionTask *)task didCompleteWithError:(NSError *)error {
    NSArray<NSString *> *info = KotobaTaskInfo(task);
    if (!info || !kotobaDone) return;
    NSString *path;
    @synchronized(self.moved) {
        path = self.moved[@(task.taskIdentifier)];
        [self.moved removeObjectForKey:@(task.taskIdentifier)];
    }
    NSInteger status = [task.response isKindOfClass:NSHTTPURLResponse.class] ? ((NSHTTPURLResponse *)task.response).statusCode : 0;
    NSString *problem = nil;
    if (error) problem = error.localizedDescription;
    else if (status >= 400) problem = [NSString stringWithFormat:@"the server answered %ld", (long)status];
    else if (!path) problem = @"the downloaded file couldn't be kept";
    kotobaDone(info[0].UTF8String, problem ? NULL : path.UTF8String, problem.UTF8String);
}

- (void)URLSessionDidFinishEventsForBackgroundURLSession:(NSURLSession *)session {
    dispatch_async(dispatch_get_main_queue(), ^{
        void (^finish)(void) = self.finishEvents;
        self.finishEvents = nil;
        if (finish) finish();
    });
}

@end

/// The app delegate's hook for a relaunch on download events (the app's
/// delegate is the framework's: the method is added to it).
static void KotobaHandleEvents(id self, SEL _cmd, UIApplication *app, NSString *identifier, void (^completion)(void)) {
    if ([identifier isEqualToString:KotobaSessionId]) {
        KotobaDownloads.shared.finishEvents = completion;
    } else if (completion) {
        completion();
    }
}

/// Once at startup: the callbacks, the session (reconnecting to downloads
/// that went on while the app was closed) and the relaunch hook.
void kotoba_bg_setup(kotoba_bg_progress_fn progress, kotoba_bg_done_fn done) {
    kotobaProgress = progress;
    kotobaDone = done;
    dispatch_async(dispatch_get_main_queue(), ^{
        id delegate = UIApplication.sharedApplication.delegate;
        SEL selector = @selector(application:handleEventsForBackgroundURLSession:completionHandler:);
        if (delegate && ![delegate respondsToSelector:selector]) {
            class_addMethod([delegate class], selector, (IMP)KotobaHandleEvents, "v@:@@@?");
        }
    });
    (void)KotobaDownloads.shared;
}

/// Start downloading `url` (with `headers`, "Name: value" lines) to
/// `destination`, as `identifier`.
void kotoba_bg_download(const char *identifier, const char *url, const char *headers, const char *destination) {
    NSURL *address = [NSURL URLWithString:[NSString stringWithUTF8String:url]];
    if (!address) {
        if (kotobaDone) kotobaDone(identifier, NULL, "bad download address");
        return;
    }
    NSMutableURLRequest *request = [NSMutableURLRequest requestWithURL:address];
    for (NSString *line in [[NSString stringWithUTF8String:headers] componentsSeparatedByString:@"\n"]) {
        NSRange colon = [line rangeOfString:@": "];
        if (colon.location == NSNotFound) continue;
        [request setValue:[line substringFromIndex:colon.location + 2] forHTTPHeaderField:[line substringToIndex:colon.location]];
    }
    NSURLSessionDownloadTask *task = [KotobaDownloads.shared.session downloadTaskWithRequest:request];
    task.taskDescription = [NSString stringWithFormat:@"%s\n%s", identifier, destination];
    [task resume];
}

// Keep the app awake while a game downloads and unpacks (desktop/src-tauri/src/vn.rs):
// the screen doesn't lock by itself, and a looping silent audio clip keeps
// the app running in the background (the app has the audio background mode).
static AVAudioPlayer *kotobaSilentPlayer = nil;
static NSInteger kotobaAwakeCount = 0;
static BOOL kotobaOldIdleTimer = NO;

/// One second of silent 8 kHz mono WAV.
static NSData *KotobaSilentWav(void) {
    const uint32_t rate = 8000, samples = 8000, size = samples;
    NSMutableData *data = [NSMutableData dataWithLength:44 + size];
    uint8_t *b = data.mutableBytes;
    memcpy(b, "RIFF", 4);
    uint32_t chunk = 36 + size; memcpy(b + 4, &chunk, 4);
    memcpy(b + 8, "WAVEfmt ", 8);
    uint32_t fmt = 16; memcpy(b + 16, &fmt, 4);
    uint16_t pcm = 1, channels = 1, block = 1, bits = 8; memcpy(b + 20, &pcm, 2);
    memcpy(b + 22, &channels, 2); memcpy(b + 24, &rate, 4);
    memcpy(b + 28, &rate, 4); memcpy(b + 32, &block, 2); memcpy(b + 34, &bits, 2);
    memcpy(b + 36, "data", 4); memcpy(b + 40, &size, 4);
    memset(b + 44, 0x80, size);
    return data;
}

void kotoba_keep_awake_start(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        kotobaAwakeCount += 1;
        if (kotobaAwakeCount > 1) return;
        kotobaOldIdleTimer = UIApplication.sharedApplication.idleTimerDisabled;
        UIApplication.sharedApplication.idleTimerDisabled = YES;
        AVAudioSession *session = AVAudioSession.sharedInstance;
        [session setCategory:AVAudioSessionCategoryPlayback withOptions:AVAudioSessionCategoryOptionMixWithOthers error:nil];
        [session setActive:YES error:nil];
        kotobaSilentPlayer = [[AVAudioPlayer alloc] initWithData:KotobaSilentWav() error:nil];
        kotobaSilentPlayer.numberOfLoops = -1;
        [kotobaSilentPlayer prepareToPlay];
        [kotobaSilentPlayer play];
    });
}

void kotoba_keep_awake_stop(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (kotobaAwakeCount > 0) kotobaAwakeCount -= 1;
        if (kotobaAwakeCount > 0) return;
        [kotobaSilentPlayer stop];
        kotobaSilentPlayer = nil;
        UIApplication.sharedApplication.idleTimerDisabled = kotobaOldIdleTimer;
        [[AVAudioSession sharedInstance] setActive:NO withOptions:AVAudioSessionSetActiveOptionNotifyOthersOnDeactivation error:nil];
    });
}

/// Stop the download with `identifier`, if it is still running.
void kotoba_bg_cancel(const char *identifier) {
    NSString *wanted = [NSString stringWithUTF8String:identifier];
    if (!wanted) return;
    [KotobaDownloads.shared.session getAllTasksWithCompletionHandler:^(NSArray<NSURLSessionTask *> *tasks) {
        for (NSURLSessionTask *task in tasks) {
            NSArray<NSString *> *info = KotobaTaskInfo(task);
            if (info && [info[0] isEqualToString:wanted]) [task cancel];
        }
    }];
}
