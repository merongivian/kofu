// Review notifications (desktop/src/reviewNotifications.ts): each shows a
// card's front; long-pressed, NotificationContent shows its back and the
// grades. A grade answered there reaches the app here (launched in the
// background if it isn't running) and is kept in the app's defaults (any
// bundle id: a sideloaded copy is re-signed under another), for the page to
// fold into the study schedule (lib.rs, `take_notification_grades`).

#import <UIKit/UIKit.h>
#import <UserNotifications/UserNotifications.h>

static NSString *const KofuPrefix = @"kofu-review-";
static NSString *const KofuCategory = @"KOFU_REVIEW";

static NSString *const KofuGradesKey = @"kofu.notificationGrades";
/// The card of the review notification last tapped, for the app to open.
static NSString *const KofuOpenKey = @"kofu.notificationOpen";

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
    // Tapped: the app opens; it shows this card (`take_notification_open`).
    if ([action isEqualToString:UNNotificationDefaultActionIdentifier] && card.length) {
        [NSUserDefaults.standardUserDefaults setObject:card forKey:KofuOpenKey];
    }
    if ([action hasPrefix:@"kofu.grade."] && card.length) {
        NSInteger rating = [[action substringFromIndex:@"kofu.grade.".length] integerValue];
        NSDictionary *grade = @{
            @"card" : card,
            @"rating" : @(rating),
            @"at" : @((long long)NSDate.date.timeIntervalSince1970),
        };
        @synchronized(KofuGradesKey) {
            NSUserDefaults *defaults = NSUserDefaults.standardUserDefaults;
            NSArray *kept = [defaults arrayForKey:KofuGradesKey] ?: @[];
            [defaults setObject:[kept arrayByAddingObject:grade] forKey:KofuGradesKey];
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

/// The grades kept since last asked, as JSON ([{card, rating, at}]), taken
/// (the caller frees it).
char *kotoba_take_notification_grades(void) {
    NSArray *kept;
    @synchronized(KofuGradesKey) {
        NSUserDefaults *defaults = NSUserDefaults.standardUserDefaults;
        kept = [defaults arrayForKey:KofuGradesKey] ?: @[];
        [defaults removeObjectForKey:KofuGradesKey];
    }
    NSData *json = [NSJSONSerialization dataWithJSONObject:kept options:0 error:nil];
    NSString *text = json ? [[NSString alloc] initWithData:json encoding:NSUTF8StringEncoding] : @"[]";
    return strdup(text.UTF8String);
}

/// The card of the notification tapped (and forget it), or "" for none.
char *kotoba_take_notification_open(void) {
    NSUserDefaults *defaults = NSUserDefaults.standardUserDefaults;
    NSString *card = [defaults stringForKey:KofuOpenKey] ?: @"";
    [defaults removeObjectForKey:KofuOpenKey];
    return strdup(card.UTF8String);
}

/// Whether Kofu may notify: `done(0)` not asked yet, 1 allowed, 2 blocked
/// (iOS asks only once; after "Don't Allow", only Settings can change it).
void kotoba_notify_permission(void (*done)(int status)) {
    [UNUserNotificationCenter.currentNotificationCenter getNotificationSettingsWithCompletionHandler:^(
                                                           UNNotificationSettings *settings) {
        switch (settings.authorizationStatus) {
        case UNAuthorizationStatusNotDetermined:
            done(0);
            break;
        case UNAuthorizationStatusDenied:
            done(2);
            break;
        default:
            done(1);
        }
    }];
}

/// Kofu's notification settings in the Settings app.
void kotoba_open_notification_settings(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        NSString *page = UIApplicationOpenSettingsURLString;
        if (@available(iOS 16.0, *)) page = UIApplicationOpenNotificationSettingsURLString;
        [UIApplication.sharedApplication openURL:[NSURL URLWithString:page] options:@{} completionHandler:nil];
    });
}
