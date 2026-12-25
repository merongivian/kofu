// A review notification, long-pressed: the card's front, Show Answer, then
// its back (reading, meaning, picture, sentence, translation) with the word
// and the sentence clip played, and Again / Hard / Good / Easy. A grade goes
// to the app (Sources/desktop/notify_bridge.m keeps it for the study
// schedule). The card comes in the notification's userInfo; the picture
// and sounds are its attachments ("image", "word", "clip").

#import <UIKit/UIKit.h>
#import <UserNotifications/UserNotifications.h>
#import <UserNotificationsUI/UserNotificationsUI.h>
#import <AVFoundation/AVFoundation.h>

@interface NotificationViewController : UIViewController <UNNotificationContentExtension, AVAudioPlayerDelegate, AVSpeechSynthesizerDelegate>
@property (nonatomic, strong) UIStackView *stack;
@property (nonatomic, strong) UILabel *front;
@property (nonatomic, strong) UIStackView *answer;
@property (nonatomic, strong) UILabel *hint;
/// What Show Answer plays, in order: recordings (NSData) or words for the
/// phone's Japanese voice (NSString, for a card with no recording).
@property (nonatomic, strong) NSMutableArray *sounds;
@property (nonatomic, strong) AVSpeechSynthesizer *voice;
@property (nonatomic, strong) NSMutableArray<NSURL *> *opened;
@property (nonatomic, strong) AVAudioPlayer *player;
@property (nonatomic, assign) BOOL revealed;
@end

static UILabel *KofuLabel(CGFloat size, UIFontWeight weight, UIColor *color) {
    UILabel *label = [UILabel new];
    label.font = [UIFont systemFontOfSize:size weight:weight];
    label.textColor = color;
    label.numberOfLines = 0;
    label.textAlignment = NSTextAlignmentCenter;
    return label;
}

@implementation NotificationViewController

- (void)viewDidLoad {
    [super viewDidLoad];
    self.sounds = [NSMutableArray array];
    self.opened = [NSMutableArray array];
    self.view.backgroundColor = [UIColor colorWithRed:0.07 green:0.08 blue:0.11 alpha:1];

    self.stack = [UIStackView new];
    self.stack.axis = UILayoutConstraintAxisVertical;
    self.stack.alignment = UIStackViewAlignmentFill;
    self.stack.spacing = 12;
    self.stack.translatesAutoresizingMaskIntoConstraints = NO;
    [self.view addSubview:self.stack];
    [NSLayoutConstraint activateConstraints:@[
        [self.stack.topAnchor constraintEqualToAnchor:self.view.topAnchor constant:22],
        [self.stack.leadingAnchor constraintEqualToAnchor:self.view.leadingAnchor constant:18],
        [self.stack.trailingAnchor constraintEqualToAnchor:self.view.trailingAnchor constant:-18],
    ]];

    self.front = KofuLabel(40, UIFontWeightBold, UIColor.whiteColor);
    [self.stack addArrangedSubview:self.front];

    self.hint = KofuLabel(14, UIFontWeightMedium, [UIColor colorWithWhite:1 alpha:0.45]);
    self.hint.text = @"Tap Show Answer";
    [self.stack addArrangedSubview:self.hint];

    self.answer = [UIStackView new];
    self.answer.axis = UILayoutConstraintAxisVertical;
    self.answer.spacing = 10;
    self.answer.hidden = YES;
    [self.stack addArrangedSubview:self.answer];

    // A tap on the card shows the answer too.
    [self.view addGestureRecognizer:[[UITapGestureRecognizer alloc] initWithTarget:self action:@selector(reveal)]];
    self.preferredContentSize = CGSizeMake(0, 190);
}

- (void)didReceiveNotification:(UNNotification *)notification {
    NSDictionary *info = notification.request.content.userInfo;
    self.front.text = info[@"front"] ?: notification.request.content.body;

    NSString *reading = info[@"reading"];
    if (reading.length && ![reading isEqualToString:self.front.text]) {
        UILabel *label = KofuLabel(20, UIFontWeightRegular, [UIColor colorWithWhite:1 alpha:0.6]);
        label.text = reading;
        [self.answer addArrangedSubview:label];
    }
    NSString *meaning = info[@"meaning"];
    if (meaning.length) {
        UILabel *label = KofuLabel(19, UIFontWeightSemibold, UIColor.whiteColor);
        label.text = meaning;
        [self.answer addArrangedSubview:label];
    }
    // The attachments read now, into memory: played from iOS's store, a
    // recording stayed silent.
    BOOL hasWord = NO;
    for (UNNotificationAttachment *attachment in notification.request.content.attachments) {
        if ([attachment.URL startAccessingSecurityScopedResource]) [self.opened addObject:attachment.URL];
        if ([attachment.identifier isEqualToString:@"image"]) {
            UIImage *image = [UIImage imageWithContentsOfFile:attachment.URL.path];
            if (image) {
                UIImageView *view = [[UIImageView alloc] initWithImage:image];
                view.contentMode = UIViewContentModeScaleAspectFit;
                view.layer.cornerRadius = 12;
                view.clipsToBounds = YES;
                [view.heightAnchor constraintEqualToConstant:170].active = YES;
                [self.answer addArrangedSubview:view];
            }
        } else if ([attachment.identifier isEqualToString:@"word"]) {
            NSData *sound = [NSData dataWithContentsOfURL:attachment.URL];
            if (sound.length) {
                [self.sounds insertObject:sound atIndex:0];
                hasWord = YES;
            }
        } else if ([attachment.identifier isEqualToString:@"clip"]) {
            NSData *sound = [NSData dataWithContentsOfURL:attachment.URL];
            if (sound.length) [self.sounds addObject:sound];
        }
    }
    // No recording of the word: the phone's voice says it (as in the app).
    NSString *say = [info[@"reading"] length] ? info[@"reading"] : info[@"front"];
    if (!hasWord && say.length) [self.sounds insertObject:say atIndex:0];
    NSString *sentence = info[@"sentence"];
    if (sentence.length) {
        UILabel *label = KofuLabel(17, UIFontWeightRegular, UIColor.whiteColor);
        label.text = sentence;
        [self.answer addArrangedSubview:label];
    }
    NSString *translation = info[@"translation"];
    if (translation.length) {
        UILabel *label = KofuLabel(15, UIFontWeightRegular, [UIColor colorWithWhite:1 alpha:0.55]);
        label.text = translation;
        [self.answer addArrangedSubview:label];
    }

    self.extensionContext.notificationActions = @[
        [UNNotificationAction actionWithIdentifier:@"kofu.show" title:@"Show Answer" options:UNNotificationActionOptionNone],
    ];
}

/// The back, its sounds, then the grades in place of Show Answer.
- (void)reveal {
    if (self.revealed) return;
    self.revealed = YES;
    self.hint.hidden = YES;
    self.answer.hidden = NO;
    [self.view layoutIfNeeded];
    CGFloat height = [self.stack systemLayoutSizeFittingSize:UILayoutFittingCompressedSize].height + 44;
    self.preferredContentSize = CGSizeMake(0, MIN(MAX(height, 190), 560));
    [self playNext];
    UNNotificationActionOptions background = UNNotificationActionOptionNone;
    self.extensionContext.notificationActions = @[
        [UNNotificationAction actionWithIdentifier:@"kofu.grade.1" title:@"Again" options:UNNotificationActionOptionDestructive],
        [UNNotificationAction actionWithIdentifier:@"kofu.grade.2" title:@"Hard" options:background],
        [UNNotificationAction actionWithIdentifier:@"kofu.grade.3" title:@"Good" options:background],
        [UNNotificationAction actionWithIdentifier:@"kofu.grade.4" title:@"Easy" options:background],
    ];
}

- (void)playNext {
    if (!self.sounds.count) return;
    id next = self.sounds.firstObject;
    [self.sounds removeObjectAtIndex:0];
    [[AVAudioSession sharedInstance] setCategory:AVAudioSessionCategoryPlayback error:nil];
    [[AVAudioSession sharedInstance] setActive:YES error:nil];
    if ([next isKindOfClass:NSString.class]) {
        AVSpeechUtterance *words = [AVSpeechUtterance speechUtteranceWithString:next];
        words.voice = [AVSpeechSynthesisVoice voiceWithLanguage:@"ja-JP"];
        if (!self.voice) {
            self.voice = [AVSpeechSynthesizer new];
            self.voice.delegate = self;
        }
        [self.voice speakUtterance:words];
        return;
    }
    self.player = [[AVAudioPlayer alloc] initWithData:next error:nil];
    self.player.delegate = self;
    if (![self.player play]) [self playNext];
}

- (void)audioPlayerDidFinishPlaying:(AVAudioPlayer *)player successfully:(BOOL)flag {
    [self playNext];
}

- (void)speechSynthesizer:(AVSpeechSynthesizer *)synthesizer didFinishSpeechUtterance:(AVSpeechUtterance *)utterance {
    [self playNext];
}

- (void)didReceiveNotificationResponse:(UNNotificationResponse *)response
                     completionHandler:(void (^)(UNNotificationContentExtensionResponseOption))completion {
    if ([response.actionIdentifier isEqualToString:@"kofu.show"]) {
        [self reveal];
        completion(UNNotificationContentExtensionResponseOptionDoNotDismiss);
        return;
    }
    [self.player stop];
    [self.voice stopSpeakingAtBoundary:AVSpeechBoundaryImmediate];
    // A grade (or opening the app): the app keeps it.
    completion(UNNotificationContentExtensionResponseOptionDismissAndForwardAction);
}

- (void)dealloc {
    for (NSURL *url in self.opened) [url stopAccessingSecurityScopedResource];
}

@end
