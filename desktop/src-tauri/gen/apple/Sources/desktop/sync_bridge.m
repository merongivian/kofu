// The sync folder (desktop/src-tauri/src/sync.rs): picked once in Files
// (iCloud Drive, or any folder app), remembered as a bookmark, opened
// again on each sync. iOS keeps iCloud files "in the cloud" until asked
// (a ".name.icloud" stand-in in their place): asked for here, and waited for
// a little, so the other devices' logs are there to read.

#import <UIKit/UIKit.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>

static UIViewController *kotoba_sync_top(void) {
    UIViewController *top = nil;
    for (UIScene *scene in UIApplication.sharedApplication.connectedScenes) {
        if (![scene isKindOfClass:UIWindowScene.class]) continue;
        for (UIWindow *window in ((UIWindowScene *)scene).windows) {
            if (window.isKeyWindow && window.rootViewController) top = window.rootViewController;
        }
    }
    while (top.presentedViewController) top = top.presentedViewController;
    return top;
}

@interface KofuFolderPicker : NSObject <UIDocumentPickerDelegate>
@property (nonatomic, assign) void (*done)(const char *bookmark, const char *name);
@end

static KofuFolderPicker *kofuPicker;

@implementation KofuFolderPicker

- (void)documentPicker:(UIDocumentPickerViewController *)controller didPickDocumentsAtURLs:(NSArray<NSURL *> *)urls {
    NSURL *url = urls.firstObject;
    void (*done)(const char *, const char *) = self.done;
    kofuPicker = nil;
    if (!url || ![url startAccessingSecurityScopedResource]) {
        done(NULL, NULL);
        return;
    }
    NSData *bookmark = [url bookmarkDataWithOptions:0 includingResourceValuesForKeys:nil relativeToURL:nil error:nil];
    [url stopAccessingSecurityScopedResource];
    if (!bookmark) {
        done(NULL, NULL);
        return;
    }
    done([bookmark base64EncodedStringWithOptions:0].UTF8String, url.lastPathComponent.UTF8String);
}

- (void)documentPickerWasCancelled:(UIDocumentPickerViewController *)controller {
    void (*done)(const char *, const char *) = self.done;
    kofuPicker = nil;
    done(NULL, NULL);
}

@end

/// Files' folder picker; `done(bookmark (base64), folder name)`, or NULLs.
void kotoba_pick_sync_folder(void (*done)(const char *bookmark, const char *name)) {
    dispatch_async(dispatch_get_main_queue(), ^{
        UIViewController *top = kotoba_sync_top();
        if (!top) {
            done(NULL, NULL);
            return;
        }
        UIDocumentPickerViewController *picker =
            [[UIDocumentPickerViewController alloc] initForOpeningContentTypes:@[ UTTypeFolder ] asCopy:NO];
        kofuPicker = [KofuFolderPicker new];
        kofuPicker.done = done;
        picker.delegate = kofuPicker;
        picker.allowsMultipleSelection = NO;
        [top presentViewController:picker animated:YES completion:nil];
    });
}

static NSMutableSet<NSString *> *kofuOpened;

/// The folder's path from its bookmark, opened (until Kofu quits); NULL if
/// it's gone. The caller frees it.
char *kotoba_sync_open(const char *bookmark) {
    NSData *data = [[NSData alloc] initWithBase64EncodedString:[NSString stringWithUTF8String:bookmark] options:0];
    if (!data) return NULL;
    BOOL stale = NO;
    NSURL *url = [NSURL URLByResolvingBookmarkData:data options:0 relativeToURL:nil bookmarkDataIsStale:&stale error:nil];
    if (!url) return NULL;
    if (!kofuOpened) kofuOpened = [NSMutableSet set];
    if (![kofuOpened containsObject:url.path]) {
        if (![url startAccessingSecurityScopedResource]) return NULL;
        [kofuOpened addObject:url.path];
    }
    return strdup(url.path.fileSystemRepresentation);
}

/// iCloud files of `dir` still in the cloud asked for; then up to `wait`
/// seconds for those named `*.jsonl` to arrive (media come when they do).
void kotoba_sync_fetch(const char *dir, double wait) {
    NSURL *folder = [NSURL fileURLWithPath:[NSString stringWithUTF8String:dir] isDirectory:YES];
    NSFileManager *files = NSFileManager.defaultManager;
    NSMutableArray<NSURL *> *awaited = [NSMutableArray array];
    for (NSString *sub in @[ @"devices", @"media" ]) {
        NSURL *inner = [folder URLByAppendingPathComponent:sub isDirectory:YES];
        for (NSURL *item in [files contentsOfDirectoryAtURL:inner includingPropertiesForKeys:nil options:0 error:nil]) {
            NSString *name = item.lastPathComponent;
            NSURL *real = item;
            // ".name.icloud": the stand-in for "name".
            if ([name hasPrefix:@"."] && [name hasSuffix:@".icloud"]) {
                real = [inner URLByAppendingPathComponent:[name substringWithRange:NSMakeRange(1, name.length - 8)]];
            }
            NSNumber *ubiquitous = nil;
            [real getResourceValue:&ubiquitous forKey:NSURLIsUbiquitousItemKey error:nil];
            NSString *status = nil;
            [real getResourceValue:&status forKey:NSURLUbiquitousItemDownloadingStatusKey error:nil];
            BOOL missing = real != item || (ubiquitous.boolValue && status &&
                                            ![status isEqualToString:NSURLUbiquitousItemDownloadingStatusCurrent]);
            if (!missing) continue;
            [files startDownloadingUbiquitousItemAtURL:real error:nil];
            if ([sub isEqualToString:@"devices"]) [awaited addObject:real];
        }
    }
    NSDate *until = [NSDate dateWithTimeIntervalSinceNow:wait];
    while (awaited.count && [until timeIntervalSinceNow] > 0) {
        [NSThread sleepForTimeInterval:0.25];
        NSIndexSet *arrived = [awaited indexesOfObjectsPassingTest:^BOOL(NSURL *url, NSUInteger i, BOOL *stop) {
            NSString *status = nil;
            [url removeCachedResourceValueForKey:NSURLUbiquitousItemDownloadingStatusKey];
            [url getResourceValue:&status forKey:NSURLUbiquitousItemDownloadingStatusKey error:nil];
            return [files fileExistsAtPath:url.path] &&
                   (!status || [status isEqualToString:NSURLUbiquitousItemDownloadingStatusCurrent]);
        }];
        [awaited removeObjectsAtIndexes:arrived];
    }
}

/// This device's name for its log ("iPhone", "iPad").
char *kotoba_device_model(void) {
    return strdup(UIDevice.currentDevice.model.UTF8String);
}
