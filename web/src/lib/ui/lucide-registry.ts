// Lucide components the app can show. Add an icon here when Icon.svelte (or icon-map.generated.json) names a new one;
// icons.test.ts fails when a name used in src/ is missing. Never import @lucide/svelte as a whole (it would ship every icon).
import type { Component } from 'svelte';
import TvMinimalPlay from '@lucide/svelte/icons/tv-minimal-play';
import SkipBack from '@lucide/svelte/icons/skip-back';
import SkipForward from '@lucide/svelte/icons/skip-forward';
import Shuffle from '@lucide/svelte/icons/shuffle';
import Repeat from '@lucide/svelte/icons/repeat';
import Repeat1 from '@lucide/svelte/icons/repeat-1';
import ListMusic from '@lucide/svelte/icons/list-music';
import Volume2 from '@lucide/svelte/icons/volume-2';
import VolumeX from '@lucide/svelte/icons/volume-x';
import AudioLines from '@lucide/svelte/icons/audio-lines';
import Disc3 from '@lucide/svelte/icons/disc-3';
import GripVertical from '@lucide/svelte/icons/grip-vertical';
import ChevronUp from '@lucide/svelte/icons/chevron-up';
import ListPlus from '@lucide/svelte/icons/list-plus';
import ListEnd from '@lucide/svelte/icons/list-end';
import FolderPlus from '@lucide/svelte/icons/folder-plus';
import Upload from '@lucide/svelte/icons/upload';
import MicVocal from '@lucide/svelte/icons/mic-vocal';
import UserRound from '@lucide/svelte/icons/user-round';
import ArrowLeft from '@lucide/svelte/icons/arrow-left';
import ArrowUpDown from '@lucide/svelte/icons/arrow-up-down';
import ArrowUpRight from '@lucide/svelte/icons/arrow-up-right';
import Bell from '@lucide/svelte/icons/bell';
import Ban from '@lucide/svelte/icons/ban';
import Bookmark from '@lucide/svelte/icons/bookmark';
import Captions from '@lucide/svelte/icons/captions';
import ListChecks from '@lucide/svelte/icons/list-checks';
import Check from '@lucide/svelte/icons/check';
import ChevronDown from '@lucide/svelte/icons/chevron-down';
import ChevronLeft from '@lucide/svelte/icons/chevron-left';
import ChevronRight from '@lucide/svelte/icons/chevron-right';
import CircleAlert from '@lucide/svelte/icons/circle-alert';
import CircleCheck from '@lucide/svelte/icons/circle-check';
import CirclePlay from '@lucide/svelte/icons/circle-play';
import CirclePlus from '@lucide/svelte/icons/circle-plus';
import CircleQuestionMark from '@lucide/svelte/icons/circle-question-mark';
import Clapperboard from '@lucide/svelte/icons/clapperboard';
import Clock from '@lucide/svelte/icons/clock';
import CloudOff from '@lucide/svelte/icons/cloud-off';
import Copy from '@lucide/svelte/icons/copy';
import CornerLeftUp from '@lucide/svelte/icons/corner-left-up';
import Cpu from '@lucide/svelte/icons/cpu';
import Database from '@lucide/svelte/icons/database';
import Download from '@lucide/svelte/icons/download';
import Ellipsis from '@lucide/svelte/icons/ellipsis';
import Film from '@lucide/svelte/icons/film';
import Folder from '@lucide/svelte/icons/folder';
import FolderSearch from '@lucide/svelte/icons/folder-search';
import Funnel from '@lucide/svelte/icons/funnel';
import Megaphone from '@lucide/svelte/icons/megaphone';
import Send from '@lucide/svelte/icons/send';
import Webhook from '@lucide/svelte/icons/webhook';
import Gauge from '@lucide/svelte/icons/gauge';
import Globe from '@lucide/svelte/icons/globe';
import HardDrive from '@lucide/svelte/icons/hard-drive';
import Heart from '@lucide/svelte/icons/heart';
import History from '@lucide/svelte/icons/history';
import House from '@lucide/svelte/icons/house';
import Inbox from '@lucide/svelte/icons/inbox';
import Info from '@lucide/svelte/icons/info';
import Key from '@lucide/svelte/icons/key';
import Layers from '@lucide/svelte/icons/layers';
import LibraryBig from '@lucide/svelte/icons/library-big';
import LifeBuoy from '@lucide/svelte/icons/life-buoy';
import Link from '@lucide/svelte/icons/link';
import ListVideo from '@lucide/svelte/icons/list-video';
import Lock from '@lucide/svelte/icons/lock';
import LogOut from '@lucide/svelte/icons/log-out';
import Minus from '@lucide/svelte/icons/minus';
import Monitor from '@lucide/svelte/icons/monitor';
import MonitorPlay from '@lucide/svelte/icons/monitor-play';
import Music from '@lucide/svelte/icons/music';
import PackageOpen from '@lucide/svelte/icons/package-open';
import Pause from '@lucide/svelte/icons/pause';
import Play from '@lucide/svelte/icons/play';
import Plug from '@lucide/svelte/icons/plug';
import Pencil from '@lucide/svelte/icons/pencil';
import Plus from '@lucide/svelte/icons/plus';
import RefreshCw from '@lucide/svelte/icons/refresh-cw';
import ScanLine from '@lucide/svelte/icons/scan-line';
import Search from '@lucide/svelte/icons/search';
import SearchX from '@lucide/svelte/icons/search-x';
import Server from '@lucide/svelte/icons/server';
import Settings from '@lucide/svelte/icons/settings';
import SlidersHorizontal from '@lucide/svelte/icons/sliders-horizontal';
import Smartphone from '@lucide/svelte/icons/smartphone';
import Star from '@lucide/svelte/icons/star';
import Tag from '@lucide/svelte/icons/tag';
import Trash2 from '@lucide/svelte/icons/trash-2';
import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
import Cast from '@lucide/svelte/icons/cast';
import Tv from '@lucide/svelte/icons/tv';
import User from '@lucide/svelte/icons/user';
import Users from '@lucide/svelte/icons/users';
import Waypoints from '@lucide/svelte/icons/waypoints';
import WifiOff from '@lucide/svelte/icons/wifi-off';
import X from '@lucide/svelte/icons/x';
import Images from '@lucide/svelte/icons/images';
import MapPin from '@lucide/svelte/icons/map-pin';
import Camera from '@lucide/svelte/icons/camera';
import ImageOff from '@lucide/svelte/icons/image-off';
import ZoomIn from '@lucide/svelte/icons/zoom-in';
import Headphones from '@lucide/svelte/icons/headphones';
import BookOpen from '@lucide/svelte/icons/book-open';
import RotateCcw from '@lucide/svelte/icons/rotate-ccw';
import RotateCw from '@lucide/svelte/icons/rotate-cw';

export const lucideIcons: Record<string, Component<Record<string, unknown>>> = {
  'arrow-up-down': ArrowUpDown,
  'arrow-up-right': ArrowUpRight,
  'ban': Ban,
  'book-open': BookOpen,
  'headphones': Headphones,
  'rotate-ccw': RotateCcw,
  'rotate-cw': RotateCw,
  'bookmark': Bookmark,
  'captions': Captions,
  'list-checks': ListChecks,
  'check': Check,
  'chevron-down': ChevronDown,
  'chevron-left': ChevronLeft,
  'chevron-right': ChevronRight,
  'circle-alert': CircleAlert,
  'circle-check': CircleCheck,
  'circle-play': CirclePlay,
  'circle-plus': CirclePlus,
  'circle-question-mark': CircleQuestionMark,
  'clapperboard': Clapperboard,
  'clock': Clock,
  'cloud-off': CloudOff,
  'copy': Copy,
  'corner-left-up': CornerLeftUp,
  'cpu': Cpu,
  'database': Database,
  'download': Download,
  'ellipsis': Ellipsis,
  'film': Film,
  'folder': Folder,
  'folder-search': FolderSearch,
  'bell': Bell,
  'megaphone': Megaphone,
  'send': Send,
  'webhook': Webhook,
  'funnel': Funnel,
  'gauge': Gauge,
  'globe': Globe,
  'hard-drive': HardDrive,
  'heart': Heart,
  'history': History,
  'house': House,
  'inbox': Inbox,
  'info': Info,
  'key': Key,
  'layers': Layers,
  'library-big': LibraryBig,
  'life-buoy': LifeBuoy,
  'link': Link,
  'list-video': ListVideo,
  'lock': Lock,
  'log-out': LogOut,
  'minus': Minus,
  'monitor': Monitor,
  'monitor-play': MonitorPlay,
  'music': Music,
  'package-open': PackageOpen,
  'pause': Pause,
  'play': Play,
  'plug': Plug,
  'pencil': Pencil,
  'plus': Plus,
  'refresh-cw': RefreshCw,
  'scan-line': ScanLine,
  'search': Search,
  'search-x': SearchX,
  'server': Server,
  'settings': Settings,
  'sliders-horizontal': SlidersHorizontal,
  'smartphone': Smartphone,
  'star': Star,
  'tag': Tag,
  'trash-2': Trash2,
  'triangle-alert': TriangleAlert,
  'cast': Cast,
  'tv': Tv,
  'tv-minimal-play': TvMinimalPlay,
  'user': User,
  'users': Users,
  'waypoints': Waypoints,
  'wifi-off': WifiOff,
  'x': X,
  'skip-back': SkipBack,
  'skip-forward': SkipForward,
  'shuffle': Shuffle,
  'repeat': Repeat,
  'repeat-1': Repeat1,
  'list-music': ListMusic,
  'volume-2': Volume2,
  'volume-x': VolumeX,
  'audio-lines': AudioLines,
  'disc-3': Disc3,
  'grip-vertical': GripVertical,
  'chevron-up': ChevronUp,
  'list-plus': ListPlus,
  'list-end': ListEnd,
  'folder-plus': FolderPlus,
  'upload': Upload,
  'mic-vocal': MicVocal,
  'user-round': UserRound,
  'arrow-left': ArrowLeft,
  'images': Images,
  'map-pin': MapPin,
  'camera': Camera,
  'image-off': ImageOff,
  'zoom-in': ZoomIn,
};
