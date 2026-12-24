// Review notifications (desktop/src/reviewNotifications.ts): each shows a
// card's front; long-pressed, NotificationContent shows its back and the
// grades. A grade answered there reaches the app here (launched in the
// background if it isn't running) and is kept in
// Application Support/com.kotoba.player/mining/notification-grades.jsonl,
// for the page to fold into the study schedule (lib.rs,
// `take_notification_grades`).

#import <UIKit/UIKit.h>
#import <UserNotifications/UserNotifications.h>

static NSString *const KofuPrefix = @"kofu-review-";
static NSString *const KofuCategory = @"KOFU_REVIEW";

static NSString *KofuGradesPath(void) {
    NSURL *support = [NSFileManager.defaultManager URLsForDirectory:NSApplicationSupportDirectory
                                                          inDomains:NSUserDomainMask].firstObject;
    NSURL *dir = [[support URLByAppendingPathComponent:@"com.kotoba.player"] URLByAppendingPathComponent:@"mining"];
    [NSFileManager.defaultManager createDirectoryAtURL:dir withIntermediateDirectories:YES attributes:nil error:nil];
    return [dir URLByAppendingPathComponent:@"notification-grades.jsonl"].path;
}

@interface KofuNotifyDelegate : NSObject <UNUserNotificationCenterDelegate>
@end

@implementation KofuNotifyDelegate

// Kofu open: still shown (the deck may not be the one on screen).
- (void)userNotificationCenter:(UNUserNotificationCenter *)center
       willPresentNotification:(UNNotification *)notification
         withCompletionHandler:(void (^)(UNNotificationPresentationOptions))completion {
    completion(UNNotificationPresentationOptionBanner | UNNotificationPresentationOptionList |
               UNNotificationPresentationOptionSound);
}

- (void)userNotificationCenter:(UNUserNotificationCenter *)center
    didReceiveNotificationResponse:(UNNotificationResponse *)response
             withCompletionHandler:(void (^)(void))completion {
    NSString *action = response.actionIdentifier;
    NSString *card = response.notification.request.content.userInfo[@"card"];
    if ([action hasPrefix:@"kofu.grade."] && card.length) {
        NSInteger rating = [[action substringFromIndex:@"kofu.grade.".length] integerValue];
        NSDictionary *line = @{
            @"card" : card,
            @"rating" : @(rating),
            @"at" : @((long long)NSDate.date.timeIntervalSince1970),
        };
        NSData *json = [NSJSONSerialization dataWithJSONObject:line options:0 error:nil];
        if (json) {
            NSString *path = KofuGradesPath();
            if (![NSFileManager.defaultManager fileExistsAtPath:path]) {
                [NSData.data writeToFile:path atomically:YES];
            }
            NSFileHandle *file = [NSFileHandle fileHandleForWritingAtPath:path];
            [file seekToEndOfFile];
            [file writeData:json];
            [file writeData:[@"\n" dataUsingEncoding:NSUTF8StringEncoding]];
            [file closeFile];
        }
    }
    completion();
}

@end

static KofuNotifyDelegate *kofuDelegate;

// Set before the app finishes launching, so a grade that launched it in
// the background is delivered.
__attribute__((constructor)) static void kofu_notify_install(void) {
    kofuDelegate = [KofuNotifyDelegate new];
    UNUserNotificationCenter.currentNotificationCenter.delegate = kofuDelegate;
}

/// Replace Kofu's review notifications with `json`: [{ id, card, at (Unix
/// seconds), title, front, reading, meaning, sentence, translation, image,
/// word, clip (file paths) }]. Empty: none. `done(granted)` once asked.
void kotoba_schedule_reviews(const char *json, void (*done)(bool granted)) {
    NSData *data = [NSData dataWithBytes:json length:strlen(json)];
    NSArray *items = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
    if (![items isKindOfClass:NSArray.class]) items = @[];
    UNUserNotificationCenter *center = UNUserNotificationCenter.currentNotificationCenter;
    center.delegate = kofuDelegate;

    void (^schedule)(void) = ^{
        [center setNotificationCategories:[NSSet setWithObject:
            [UNNotificationCategory categoryWithIdentifier:KofuCategory
                                                   actions:@[ [UNNotificationAction actionWithIdentifier:@"kofu.show"
                                                                                                    title:@"Show Answer"
                                                                                                  options:UNNotificationActionOptionNone] ]
                                         intentIdentifiers:@[]
                                                   options:UNNotificationCategoryOptionNone]]];
        [center getPendingNotificationRequestsWithCompletionHandler:^(NSArray<UNNotificationRequest *> *pending) {
            NSMutableArray *old = [NSMutableArray array];
            for (UNNotificationRequest *request in pending) {
                if ([request.identifier hasPrefix:KofuPrefix]) [old addObject:request.identifier];
            }
            [center removePendingNotificationRequestsWithIdentifiers:old];
            NSString *tmp = NSTemporaryDirectory();
            for (NSDictionary *item in items) {
                UNMutableNotificationContent *content = [UNMutableNotificationContent new];
                content.title = item[@"title"] ?: @"Review";
                content.body = item[@"front"] ?: @"";
                content.sound = UNNotificationSound.defaultSound;
                content.categoryIdentifier = KofuCategory;
                content.threadIdentifier = @"kofu-review";
                NSMutableDictionary *info = [NSMutableDictionary dictionary];
                for (NSString *key in @[ @"card", @"front", @"reading", @"meaning", @"sentence", @"translation" ]) {
                    if ([item[key] isKindOfClass:NSString.class]) info[key] = item[key];
                }
                content.userInfo = info;
                // The picture and sounds: copies (iOS moves an attachment's
                // file into its own store). The picture hidden in the banner:
                // it would give the answer away.
                NSMutableArray *attachments = [NSMutableArray array];
                for (NSString *key in @[ @"image", @"word", @"clip" ]) {
                    NSString *path = item[key];
                    if (![path isKindOfClass:NSString.class] || !path.length) continue;
                    NSString *copy = [tmp stringByAppendingPathComponent:
                        [NSString stringWithFormat:@"%@-%@-%@", item[@"id"], key, path.lastPathComponent]];
                    [NSFileManager.defaultManager removeItemAtPath:copy error:nil];
                    if (![NSFileManager.defaultManager copyItemAtPath:path toPath:copy error:nil]) continue;
                    NSDictionary *options = [key isEqualToString:@"image"]
                        ? @{ UNNotificationAttachmentOptionsThumbnailHiddenKey : @YES }
                        : @{};
                    UNNotificationAttachment *attachment =
                        [UNNotificationAttachment attachmentWithIdentifier:key
                                                                       URL:[NSURL fileURLWithPath:copy]
                                                                   options:options
                                                                     error:nil];
                    if (attachment) [attachments addObject:attachment];
                }
                content.attachments = attachments;
                NSTimeInterval wait = [item[@"at"] doubleValue] - NSDate.date.timeIntervalSince1970;
                UNTimeIntervalNotificationTrigger *trigger =
                    [UNTimeIntervalNotificationTrigger triggerWithTimeInterval:MAX(wait, 5) repeats:NO];
                NSString *identifier = [KofuPrefix stringByAppendingString:[item[@"id"] description]];
                [center addNotificationRequest:[UNNotificationRequest requestWithIdentifier:identifier
                                                                                    content:content
                                                                                    trigger:trigger]
                         withCompletionHandler:nil];
            }
        }];
    };

    if (!items.count) {
        schedule();
        done(true);
        return;
    }
    [center requestAuthorizationWithOptions:(UNAuthorizationOptionAlert | UNAuthorizationOptionSound)
                          completionHandler:^(BOOL granted, NSError *error) {
        if (granted) schedule();
        done(granted);
    }];
}
